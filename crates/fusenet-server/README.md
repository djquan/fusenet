# fusenet-server

`fusenet serve`: one process that downloads like SABnzbd, searches usenet indexers like Prowlarr, and speaks both of their APIs. The build plan is [`docs/web-server/plan.md`](../../docs/web-server/plan.md). This crate is being built milestone by milestone, so this file lists only what exists:

- M2: the skeleton.
- M3: the first usable slice.
- M4: the live queue.
- M5, the add side: a category's `pp` and `priority`, [`no_dupes`](#duplicates), a job's list of passwords and [the watched folder](#the-watched-folder).
- M5, the run side: [what a finished job leaves](#the-server-step-and-the-numbers-m5).
- M6: [the indexer client](#the-indexer-client), the per-indexer Newznab feeds and the download proxy.
- M7: [the aggregate feed and the search](#the-aggregate-feed-and-the-search): one Newznab feed over every indexer, `/api/v1/search`, and the grab of a release as a job.
- M8, the foundation of [the UI](#the-ui): the shell, the assets, sessions and CSRF, the live stream and the Queue page. [Settings and System](#settings-and-system) are built on it.
- M9, the SABnzbd half of Tier 2, which [`docs/sabnzbd-tier2.md`](docs/sabnzbd-tier2.md) describes: [`set_config` and `del_config`](docs/sabnzbd-tier2.md#set_config-and-del_config), [the queue and job edits](docs/sabnzbd-tier2.md#the-queue-and-job-edits) (`rename`, `sort`, `purge`, `switch`, `change_cat` and the rest), [the reads and the history side](docs/sabnzbd-tier2.md#the-reads-and-the-history-side) (`get_files`, `get_scripts`, `translate`, `warnings`, `retry`, `retry_all`, `mark_as_completed`), [`addlocalfile`](docs/sabnzbd-tier2.md#addlocalfile) and [`/metrics`](docs/sabnzbd-tier2.md#metrics). A [summary](#sabnzbd-tier-2-m9) is below.
- M9, Prowlarr's side: [Tier 2 of Prowlarr's API](#prowlarrs-tier-2): the reads that dashboards make of `/api/v1`.
- M10, [connecting an app in one step](docs/connect-apps.md): Settings, Apps adds fusenet to Sonarr, Radarr or Lidarr as its Newznab indexers and its SABnzbd download client, and keeps them right. A [summary](#connecting-apps-m10) is below.
- M11, the SABnzbd full surface, which [`docs/sabnzbd-tier3.md`](docs/sabnzbd-tier3.md) describes, part by part: [`output=xml`](docs/sabnzbd-tier3.md#output-as-xml) for every mode, [`get_config` in full](docs/sabnzbd-tier3.md#get_config-in-full-and-set_config_default), [the keys, `test_server` and the backups](docs/sabnzbd-tier3.md#keys-server-tests-backups-and-the-modes-that-answer-empty), and [the bulk deletes, the orphans and the modes that act on the engine's work](docs/sabnzbd-tier3.md#the-bulk-deletes-the-orphans-and-the-modes-that-act-on-work-in-progress).
- [Seerr](#seerr): the part of Sonarr's and Radarr's API that Seerr uses.
- Watched series, S3 to S6 of [`docs/series/plan.md`](../../docs/series/plan.md): the tables, the TVmaze client, [the `series` service](#watched-series), [the watcher](#the-watcher) that searches, grabs and files the episodes, [the Series pages](#the-series-pages), and the `series.sh` journey of the verify skill that follows a show from Add, with nothing set first, to the file in the library.

The [server](#the-server) runs, with auth, a first run and `/setup`, [adds jobs](#the-add-path) by upload and by link, runs them through [the dispatcher](#the-dispatcher), which suspends the job that holds the engine when its user pauses it or a higher priority waits, and answers the SABnzbd API of Sonarr, Radarr, Lidarr, Prowlarr and NZBHydra2 (the lists of [`queue` and `history`](#the-queue-and-the-history) and the actions that pause, resume, delete and prioritise) and of the dashboards and apps of Tier 2 ([`set_config`, the edits of a job, `retry`, `addlocalfile`, `/metrics`](#sabnzbd-tier-2-m9)). [The HTTP layer](#the-http-layer), [the job model](#the-job-model), [the store](#store) and [the outbound client](#the-outbound-client) are below it.

## The server

`fusenet_server::run(ServeOptions)` is `fusenet serve`. The startup order is the plan's:

```mermaid
flowchart TB
  p["config path rule"] --> l["lock the data dir"]
  l --> c["open the config, or make it with its keys"]
  c --> t["read the certificate and key, if the config names them"]
  t --> s["open the store, sweep nzb/tmp"]
  s --> b["bind the listener"]
  b --> m["begin the run: boot_id, clean_exit 0, the power-loss marker"]
  m --> live["live settings, engine if a server is enabled"]
  live --> w["config writer thread"]
  w --> seed["seed tv, movies, music once"]
  seed --> d["dispatcher: power-loss rule, NZBs lost, then the queue"]
  d --> t["setup token while no password is set"]
  t --> serve["accept loop, router, handlers"]
  serve -->|"SIGTERM, SIGINT, shutdown, restart"| stop["stop listening, requests in flight finish 3 s, stop dispatching 2 s, engine.shutdown 8 s, followers finish 5 s, clean_exit 1, store"]
  serve -->|"SIGHUP, POST /native/v1/reload"| reload["reread the config"]
```

| Module | Owns |
| --- | --- |
| `serve.rs`, `stop.rs` | `run`, `ServeOptions`, `ServeError`, the signals, the stop. `stop.rs` is how a request asks for the stop: `StopRequest` (the first ask decides) and `Stopped`, which `run` returns and the CLI turns into the exit code (0, or 75 for a restart) |
| `apps/`, `domain/appsync.rs`, `store/apps.rs` | [Connecting apps](#connecting-apps-m10): `AppSync` (the probe, the sweeps, one run against one app, the reports), `arr.rs` (the client of an app's API), `wire.rs` (an app's JSON as the diff reads it and as it is written), the pure diff of what fusenet wants against what the app holds, and `app_remote` |
| `settings.rs` | `Live`: the snapshot every request reads (keys, password hash, `Host` list), the engine slot (`EngineSlot`, a `watch` that holds the one `Engine` once an enabled server exists, and tells the dispatcher when its servers change), live apply of a changed file (the servers and `rate_limit` reach the engine), the default categories |
| `config_writer.rs` | `ConfigWriter`: one thread that owns the `ConfigFile`. Every edit, reload and secret store runs on it, one at a time, and is applied to `Live` before the caller hears of it. A key or password change ends every session |
| `app.rs` | `AppState`: what a handler reaches (settings, store, writer, the dispatcher, the add path, hasher, the login limits). It makes the add path's `Wake` from the dispatcher, so an add or a fetched NZB wakes the queue |
| `dispatch.rs`, `follow.rs`, `post.rs`, `live.rs` | The dispatcher, the follower of each job the engine runs, the server step after the engine, and the live snapshot. [The dispatcher](#the-dispatcher) below |
| `watch.rs` | The watched folder: `Watcher`, the task that polls `[downloads] watch_dir`, and the `Tracker` that says which files have been unchanged for a whole window, and `ScanNow`, which `watched_now` asks the watcher to look with. [The add path](#the-add-path) below |
| `unfollowed.rs` | Files and folders in places others may write: the open flags that never follow a link and never wait on a FIFO (through `rustix`), `open_regular`, and `only_owners_replace`, the rule of when only an entry's owner may swap it in its folder, which the watched folder's `added/` and the permissions walk share |
| `redact.rs`, `logging.rs` | The secret-value set and the name rules (`apikey=`, `password=`, ...) that every log line passes through; the log on stderr and in `logs/fusenet.log`, an event a line, with a control character as an escape; `Logs::announce`, the one way to print a line unredacted (the setup token, whose line starts with `SETUP_TOKEN_LINE`); `Logs::tail`, the end of the file for `showlog`, and `Logs::purge` for `purge_log_files` |
| `browse.rs` | The folder lister of `browse`: names and kinds, the sort, the junk list, the cut at 5,000 in a heap of that size, and the walk up from a path that is no folder |
| `http/auth/` | `Keys` and their levels, the `Host` list (`host.rs`), the client behind a proxy and whether it is local (`proxy.rs`), PBKDF2 hashing behind a semaphore of 1 (`password.rs`), the session cookie (`session.rs`), the login and failure limits (`throttle.rs`) |
| `http/ctx.rs`, `handlers.rs`, `setup.rs`, `login.rs`, `native.rs`, `pages.rs`, `reply.rs`, `logged.rs` | A request as a handler sees it (who it is, whether its `Host` is checked, its form body, the same-origin check and the CSRF gate), the answer of each route of the table, the pages with no visitor (askama templates in `templates/`), the request log |
| `http/ui/`, `static/`, `templates/` | [The UI](#the-ui): the assets (row 12), the shell, the pages, the Queue page and its buttons, the live hub and the stream (`/native/v1/events`) |
| `admin.rs`, `reload.rs` | `fusenet auth set-password` and `rotate-key`, `fusenet health`, and the blocking requests they make of a running server: `ask_to_reload` and `ping`. A reload is asked only of a server that holds the data directory (its shared `flock` on `fusenet.running`), at the address it recorded in `fusenet.lock`, so the full key goes to no other program on the port; with no holder the answer is "not running" and nothing is sent. `health` sends no key and goes to the recorded address while its pid is alive, else to the file's `listen`. Both speak TLS to a server that has its own certificate |
| `tls.rs` | The server's own HTTPS: `acceptor` reads `tls_cert_file` and `tls_key_file`, and `TlsListener` gives the accept loop connections whose handshake runs in their own tasks ([HTTPS](#https)) |
| `crash.rs` | `crash_point!`, from the `crash-points` feature |

Decisions the plan left open:

- **Live apply.** `[web]` keys, `password_hash`, `auth`, `allowed_hosts`, `trusted_proxies`, `local_networks` and `auth_header` apply at once, because each request reads the `Live` snapshot (an `RwLock<Arc<Snapshot>>`). `listen`, `url_base`, `data_dir` and the TLS files apply after a restart, as HP15 says, so the router keeps the `url_base` it was built with. The first enabled `[[server]]` builds the engine into the slot. After that, `rate_limit` reaches the engine at once (`Engine::set_rate_limit`, which the running job follows within two seconds), and a change to the enabled servers, their logins included, is checked by `Engine::set_servers` and taken by `ServerStatus`, and the next job is submitted to its servers but those whose login was refused (`Engine::submit_to`) while the running one keeps its list. A queue held for the servers is probed at once with the new list (`EngineSlot::servers_changed`), not at its next probe. `work_dir` is the one setting the engine fixes at `new`: a file that names another directory is saved and `Live::restart_pending` is true (`/native/v1/status` shows it) until the file names the directory the engine works in. Servers the engine refuses (none enabled, a CA file it cannot read) are saved too, with the old list in force, the reason in `engine.error` of the status, and `restart_pending` true until the file is right.
- **No password, `auth = external`.** A request through a trusted proxy that names a user in `auth_header` reaches the UI with no password set. Every other request goes to `/setup`.
- **Setup.** The news server is optional on the page (an empty host saves none). A config file that cannot be replaced still takes the password, in `secrets.toml`; the server and folders are then not saved, and a log line and a `warning` row say so.
- **A Host with a dot.** The machine's name is the kernel's hostname (`/proc/sys/kernel/hostname`) and `$HOSTNAME`. A fully qualified name the kernel does not know goes in `allowed_hosts`.
- **Cross-site posts.** `/login` and `/setup` need an `Origin` (or `Referer`) that names the host. A request with neither passes: it is not a browser's cross-site post. Everything else a visitor changes (`/logout`, `/logout/everywhere`, a session's `POST /native/v1/*`, every button of the UI) needs that and the visitor's CSRF token. A call by key is exempt. [The UI](#sessions-csrf-and-the-headers) has the token.
- **Passwords** need 8 characters, here and in `fusenet auth set-password`.
- **`--listen`** overrides `[web] listen` for one run, and a first run writes it into the file it makes. It is held to the file's rule (`fusenet_config::parse_listen`): an address with a port, and a port that is not 0, since the system would give another at every start and nothing could say where the server is. The server writes the address it bound on the second line of `<data_dir>/fusenet.lock`, after its pid, so `fusenet auth` finds a server that was started with the flag.

### Handing the SABnzbd API over

`http/handlers.rs` sends rows 1 and 4 (`Route::Sab`, `Route::SabNoMode`) to `sab::plan(params, presented, app, facts)`. A plan is either the answer, when the settings alone make it (a refusal, an error, `version`, `auth`, `get_config`, `get_cats`), or a `Need` (the table in [SABnzbd mapping](#sabnzbd-mapping)). `http/api.rs` runs a `Need`: it reads the store, does the add, asks the dispatcher to change the queue or the config writer to change the file, and calls the pure function of that mode. It holds a `Call` (the app, the settings snapshot and the staged files), not the request, because the request's body cannot be shared between threads across an await. The `Facts` come from one `Snapshot`, so a reload in the middle of a request cannot mix two files:

| `Facts` field | Comes from |
| --- | --- |
| `settings` | `Snapshot::settings` |
| `api_key`, `nzb_key` | `Keys::api_key()` and `Keys::nzb_key()`, the keys as the settings resolve them (a key can live in an environment variable or a file) |
| `work_dir`, `complete_dir` | `Snapshot::dirs`, absolute: `ConfigFile::work_dir()` (`~` expanded, the engine's default when the file has none, relative to the working directory) and `[downloads] complete_dir` (relative to the file), each falling back to the setup page's default under the data directory |
| `data_dir`, `config_file` | `Startup` |
| `status` | `http::measure::status`: the process's uptime from `Startup::started`, its pid, `paused` (the user's pause, from `Store::pause_state`) and `pause_left` (a timed pause's time left), `statvfs` of both folders on a blocking thread (the nearest folder above one that does not exist yet), and the newest 20 `warning` rows of the store (`Store::recent_warnings`), oldest first, each as `WARNING` with its `kind` as the origin |

`queue` and `history` read the speed, the stage and the bytes of each job the engine runs from the dispatcher's `Board` (`LiveProgress`). Only `fullstatus` and `queue` measure `status`, from a caller the key check lets in, so a poll of `version`, a `history` read and a flood of refused keys cost no disk read. A timed pause that has run out is not reported as a pause, whether or not the dispatcher has taken it off yet. A 403 is written down as a `warning` row, at most one a minute from an address (`AppState::refused`).

Row 4, an `/api` request with parameters and no `mode` and no `t`, is `Route::SabNoMode`, so the key check applies to it: SABnzbd 4.5.4 gives a missing mode the level of a mode it does not know, the full key. A caller with no key gets `403 API Key Required`, a wrong key or the NZB or feed key `403 API Key Incorrect`, and the full key `{"status":false,"error":"not implemented"}`. The router answers only `GET /ping` itself.

## The HTTP layer

| Item | Role |
| --- | --- |
| `http::accept::serve(acceptor, service, limits, exempt, shutdown)` | The accept loop of HP8. Closes a connection that idles 60 s, takes 10 s over a request head, or is the 33rd from its address; at 256 connections it closes the idlest one with no request in flight from the busiest address. Stops listening when `shutdown` resolves, tells each connection to finish what it is answering and close, and returns when none is left or after `Limits::drain` (3 s), so that the answer of `shutdown` is on the wire before the process can go |
| `tls::TlsListener`, `tls::acceptor(cert_file, key_file)` | The server's own HTTPS. `TlsListener` wraps an `Acceptor` and gives the loop a connection whose handshake has not run: it runs inside the connection's task, on its first read or write, under a 10 s clock, so a client that says nothing holds a slot of its address's cap but never the accept loop. `acceptor` reads the PEM files and refuses with a `TlsError` that names the setting and the path (no file, no certificate, no key, a key of another certificate). It offers `http/1.1` only, so a browser that offers `h2` first is answered in HTTP/1.1 |
| `Acceptor`, `Serve` | The loop is generic over where connections come from (a `TcpListener`, or a test's wrapper) and over what answers them. `Serve::serve` gets the peer's address, which no header can carry |
| `http::router::Router::new(config, credentials, handlers)` | The dispatch table over `Serve`. `RouterConfig` holds the `fusenet_config::UrlBase`, the directory file parts stream to, and `BodyLimits` |
| `Handlers::handle(route, routed)` | The one entry point behind the router. A `Route` is a row of the table (`Sab`, `Aggregate`, `Download(IndexerId)`, `ProwlarrV1`, `Ui`, ...); a `Routed` holds the peer, the request head, the merged `Params`, what the caller `Presented`, the staged `files` and the unread `body`. `Unimplemented` answers every route with a 404, until the real handlers replace it |
| `Credentials::level(key, source)` | The router's only question to auth: is this key valid where it was shown, and at what `KeyLevel` (`Full`, `Nzb`, `Feed`) |
| `fusenet_config::UrlBase` | Validates `url_base`. Its reserved names are `RESERVED_URL_BASES`, and a test holds that list to the first segments of the router's table |
| `http::body::ApiReader`, `StagedFile` | The body rule. A file part streams to a file of mode 0600 in the upload directory, synced, and is removed when its `StagedFile` drops unless a handler calls `keep` |

### HTTPS

With `tls_cert_file` and `tls_key_file` under `[web]`, `fusenet serve` answers HTTPS on its listen address and does not answer cleartext there. The plan's default stays a reverse proxy in front of plain HTTP ([Q27](../../docs/web-server/plan.md#other-questions)); this is for a server that is reached directly. The files are read at start, before the store opens, so a pair that cannot be used stops the start with exit code 2 and no database made. A key that other users can read earns a warning. A new certificate (an ACME renewal) takes a restart.

- **The session cookie is `Secure`** and the first-run line names an `https://` address, because `Startup::tls` is set. A proxy in front that sets `X-Forwarded-Proto` still decides it when the server has no certificate of its own.
- **`fusenet auth` trusts one certificate.** They reach the server on the loopback address, which the certificate is not for, so they accept exactly the first certificate of `tls_cert_file` and verify the handshake's signature against it (`reload::Pinned`), and no other.
- **The accept loop does not change.** The per-address cap, the total cap, the eviction and the clocks of HP8 count a TLS connection from its TCP connect, as before.

The router answers one thing itself, `GET /ping`. Everything else goes to `Handlers::handle`, row 4 (`Route::SabNoMode`) included.

## Limits the loop and the rule enforce

| Limit | Value |
| --- | --- |
| Header timeout, idle timeout | 10 s from a head's first byte, 60 s from the last answer. No clock while a request is in flight |
| Connections | 32 per source address (not for a trusted proxy), 256 in all, a request head of at most 64 KiB |
| Before a key that may upload | 64 KiB of body in all, framing included; no file part; 4 such bodies at once, 4 more wait up to 2 s for a slot and then get 503, and one past those gets 503 at once; a body not sent in full 10 s after it took its slot gets 408 |
| After it | 64 KiB per non-file field, 1 MiB of non-file fields in all, 100 MiB in at most 4 file parts, 64 KiB of framing (boundaries, part headers, a preamble), and a `Content-Length` over the sum refused before any of it is read |
| Urlencoded body | 64 KiB, refused from its `Content-Length` before any of it is read |

Every refusal is a status, never a silent close: 403 for a file part with no valid key (`API Key Required` or `API Key Incorrect`, as SABnzbd words them), 413, 408, 503, 400.

## Tests

`cargo test -p fusenet-server` runs everything. The tests use real sockets and no mocks; some need Linux loopback's whole `127.0.0.0/8`, and `a_poll_gets_through_a_flood_of_idle_sockets` needs `ulimit -n` of at least 8,512.

- `tests/accept.rs` drives the accept loop with a test service: the two clocks, the per-address cap and the exemption, who is evicted at the total cap, a head over the limit, a failing accept, a stop, and HP8's flood of 2,000 idle sockets with a poll behind them.
- `tests/tls.rs` runs the accept loop over `TlsListener` with the certificates of `fixtures/web/tls`: a silent connection neither holds up the next client nor outlives its handshake clock, it counts against its address's cap, a cleartext request is not answered in HTTP, a client that trusts another CA refuses the server, `fusenet auth`'s pinned client trusts the file's certificate and no other, and each way the files can be wrong has its own `TlsError`.
- `tests/routes.rs` pins every row of the table and the order they match in, with no base, with a base, and with a base a proxy strips. It routes the 150 recorded SABnzbd requests and the 19 entries of the client request corpus (`tests/client-requests/`, each with a citation from the client's source).
- `tests/body.rs` pushes 50 MiB bodies of every shape through the rule and checks the answer, the bytes the server read from the socket (under 128 KiB when it refuses), and that no staged file is left. It also covers where a key has to be, the four slots, and the stall clock.
- `tests/memory.rs` reads the peak resident set: a 50 MiB file part streams in a few MiB, where a 50 MiB field, allowed for the test, is held whole. An endless part header is bounded by count in `tests/body.rs`.
- `tests/sab_conformance.rs` replays the 28 recorded requests whose mode is built (`version`, `auth`, `get_config`, `get_cats`, `fullstatus`, `status`, and every `err_*`) through `sab::answer`: 19 match their recording, and 9 deviate, each listed with its reason in `tests/sab-deviations.toml`. A deviation with no reason, or one that no longer deviates, fails the suite. `tests/support/replay.rs` holds the picking and the judging, and `fusenet-cli/tests/sab_conformance.rs` runs the same 28 against a real `fusenet serve` over HTTP, with the same file: the same 19 match and the same 9 deviate. That includes `version_sabnzbd_prefix` (the router answers `/sabnzbd/api` where 4.5.4 404s) and `err_hostname_check` (a request with a key is not checked for its `Host`), which are deliberate differences of the router and the auth layer, so they stay.
- `tests/sab_conformance_m3.rs` replays the recorded requests that add a job or list the queue or the history (`addfile_*`, `addurl_*`, `queue*`, `history*`, but not their actions) through `sab::plan` and what the handler runs for it: the real adder over a real store, filled with a scenario of every kind of slot, and the same store reads. 54 match and 1 deviates, with its reason in `tests/sab-deviations.toml`: the int `priority` of a Grabbing slot. The four XML recordings of these (`addfile_xml`, `queue_empty_xml`, `queue_xml_withjobs`, `history_xml`) match, since the helper that answers for the handler writes the XML as the handler does. The comparator reads types, so a second test, `the_duplicate_fixtures_get_their_recorded_answers_under_each_policy_through_the_mapping`, replays the nine recordings of HP14 (`addfile_dup_*`, `queue_dups`, `history_dups`, `history_dups_after`, `DUPLICATE_FIXTURES` in `tests/support/replay.rs`) in the order SABnzbd made them, with the policy set in the settings where the recording used `set_config` (M11), and holds each answer to the recorded shape exactly and to the values that are the recording's point (`replay::pinned`): whether the add was taken, each slot's status and labels, the message of the failed duplicate. `fusenet-cli/tests/sab_conformance.rs` does the same against the binary. The Tier 1 actions need a dispatcher, so `fusenet-cli/tests/sab_conformance.rs` replays them (23 requests, `REPLAYED_ACTIONS` in `tests/support/replay.rs`): 20 match, and the three that delete with `all`, `failed` or `completed` deviate because they answer not implemented.
- The recorded requests of M11 that a lane has built (`REPLAYED_M11`: all twelve Tier 3 recordings, `browse`, `set_config_default`, the refusal and the rotation of `config&name=set_apikey` and the old key after it, `eval_sort`, `gc_stats`, `qstatus`, `rss_now`, `showlog_head`, `shutdown` and `watched_now`) replay only through the binary, in `fusenet-cli/tests/sab_conformance_m11.rs`, and match with no row in the deviations file. `NOT_YET` is empty, and `tests/sab_conformance.rs` fails when a recording is in no list or in two or when anything waits ([Tier 3](docs/sabnzbd-tier3.md#replaying-the-recordings)).
- `tests/sab_inert.rs`, `tests/sab_keys.rs` and `tests/sab_test_server.rs` hold the mapping of the modes of [the Tier 3 section on keys, server tests, backups and the inert modes](docs/sabnzbd-tier3.md#keys-server-tests-backups-and-the-modes-that-answer-empty); `tests/key_rotation.rs` runs the config writer's `rotate_key` against real files and a store, and `tests/backup.rs` runs `backup::create` on a real store.
- The 27 recorded requests of M9 (`REPLAYED_M9`) replay only through the binary, in `fusenet-cli/tests/sab_conformance.rs`: 26 match and 1 deviates, `set_config_server`, because a news server is not on the `set_config` allowlist. The tests of the modes themselves, `addlocalfile` and `/metrics` among them, are in [`docs/sabnzbd-tier2.md`](docs/sabnzbd-tier2.md), a table at the end of each section.
- `tests/add_names.rs`, `tests/add_intake.rs` and `tests/add_choice.rs` hold the rules of `src/add/` as functions: `scan_password` against every notation and name, the folder name (a 300-byte name, `___`, a password that must not reach it), the blanking of a link's keys (also when a name is percent-encoded, and the password of a user name), gzip under the cap (a bomb, several members, a cut file, a file at the cap and one byte over), and the category, priority and `pp` of every value a client can send. `tests/adder.rs` runs the adder and the grabber on a real store, real settings and real listeners: a row's every field, numbering and a race of 16 adds, the retries, `Retry-After`, a refused address with the listener never connected to, `resume_grabs`, and a job deleted while its link is fetched.
- `tests/dupes.rs` holds `no_dupes` in the writer's add transaction against a real store: every policy against a duplicate of a completed job and of a job in each stage of the queue (a grabbing one, a held one, one in its server step), a Force job, the name in ASCII case and the content by its hash, a failed or deleted job that is no duplicate and an archived one that is, an alternative that is not compared with, the label that survives the moves of a job and not a retry, a fetched NZB judged as an add is, and 200 identical adds in one batch that leave one plain job.
- `tests/grab_once.rs` holds the Search page's grab in the same transaction: forty grabs of one release at once, by either of its copies, add one job linked to its release and the rest answer with it; an app's grab and a grab of another release add their jobs; a release whose job completed, failed or was deleted is grabbed again.
- `tests/watch.rs` runs the watcher against a real store, adder and files with a poll every 60 ms: a file named by its name and moved to `added/`, a copy that goes on, gzip and odd names (not UTF-8 included) taken and the rest left (`.txt`, `.nzb.part`, a hidden file, a directory, a link), a file that is no NZB left with one warning and read again when it changes, a hostile name escaped in the warning, a missing folder said once, a changed and an unset `watch_dir` applied with no restart, a duplicate that `no_dupes` discards moved with no job, a file that cannot be moved added once, an `added/` that the watched folder's owner linked elsewhere followed, and not followed in a watched folder others may write, a watched FIFO or link refused without waiting, at most `n` files looked at in a poll, and a task that ends when the store closes. The rule of the window is held by the tracker's tests there and in `src/watch.rs`, and the looks that `watched_now` asks for (a settled file taken without waiting for the poll, a file that is being written never taken through thirty asks, no watched folder) are there too.
- `tests/sab_queue.rs` and `tests/sab_history.rs` hold the mapping of the two lists: the status of every combination of stage, pause, priority and live stage is one of Sonarr's 16 names, the JSON type of every field, each filter and the count it leaves alone, the header's sums, the time left and its day form, and the jobs in post-processing at the top of history. `tests/sab_add.rs` holds who may add, what a request asks for and the two answers.
- `tests/folders.rs` holds [the folder of a job](#the-folder-of-a-job): numbering by every stage, archived history, case, the disk, a 300-byte name, a race of 48 adds, `fetched` and the re-pick after `OutputExists`.
- `tests/sab_act.rs` holds what a pause, a resume, a delete and a priority read of a request (a comma list with its blanks dropped, `del_files`, `archive` defaulting to archiving, the words that mean many jobs) and the answers.
- `tests/sab_access.rs`, `tests/sab_answers.rs` and `tests/sab_format.rs` hold the level of every mode of 4.5.4's `_api_table`, the `(access, credential)` grid with the feed key, each refusal and error body, the values of every M2 answer, that a secret is absent for every credential but the full key, and the formatters against numbers 4.5.4's own functions printed.
- `tests/shape.rs` and `tests/harness.rs` test the harness itself. The shape comparator (`tests/support/shape.rs`) is what the SABnzbd conformance tests will use: 150 of 150 recorded answers match themselves, and no single mutation that changes a type tree gets by.
- `tests/app_remote.rs` runs the store's `app_remote` commands against a real database file: the rows of an app read back with their key digests across a restart, a row replaced and not doubled, one app never seeing another's, and the rows of an app that left the settings dropped. The diff of [connecting apps](docs/connect-apps.md#the-diff) and the JSON of each app, from the schemas of the real ones, are unit tests in `src/domain/appsync.rs` and `src/apps/wire.rs`.
- `tests/config_writer.rs` runs the config writer against real files, a store and the live settings: 32 concurrent edits all land with the comments kept, an invalid edit changes nothing, a file changed behind its back is refused until reloaded, a key or password change ends the sessions, the first enabled server builds the engine, and then a server edit (a new port, another server, a disabled one, a changed password) shows in what the engine logs in to with no restart, a server edit the engine cannot take is saved with its reason, `rate_limit` reaches the engine and lifting it does too, and `work_dir` waits for a restart.
- `tests/sessions.rs` covers the store's session, meta-delete and warning commands. `tests/crash_points.rs` (feature `crash-points`) aborts a child at each of the store's three crash points and reads the end state, and at `mid_begin_run`, where the next start in the same boot finds the clean stop before it.
- `fusenet-cli`'s `tests/serve_ui_apps.rs` drives the Apps page through the binary against listeners that answer as a real Sonarr and a real Radarr did, with a 401, a redirect and a login page: [what each wrong value and each wrong app is told](docs/connect-apps.md#tests). The journey `serve-connect-app` runs the rest against real containers.
- `fusenet-cli`'s `tests/serve*.rs`, `sonarr_slice.rs` and `sab_conformance.rs` run the whole server as a process, with a news server behind it where a job downloads: Sonarr, Radarr and Lidarr add, poll, import and remove a job; the corpus requests of Prowlarr and NZBHydra2 add and download; the three outages, the disk hold and the power loss hold and release the queue (with `--features crash-points`); the recorded requests replay. The README of `fusenet-cli` lists them.
- Unit tests in `src/http/` cover the credential grid, the table's matching and `UrlBase`, and, on a body that arrives chunk by chunk, that the rule pulls at most 64 KiB and one chunk before a key.

## SABnzbd mapping

`src/http/sab/` is the SABnzbd API as pure mapping: parameters in, the answer 4.5.4 would give out, from the settings, the job rows and a few numbers the caller measured. It reads no file, no clock and no socket. It answers `version`, `auth`, `get_config`, `get_cats` and `translate` from the settings alone, and for every other mode it names what the caller has to read or do, a `Need`, which `http/api.rs` carries out:

| `Need` | Modes | Carried out by |
| --- | --- | --- |
| `FullStatus` | `fullstatus`, `status` with no action | `http::measure::status` and the store |
| `Queue`, `History` | `queue` and `history` with no action | `http/read.rs`, the rows of one answer in one read transaction |
| `AddFile`, `AddUrl` | `addfile`, `addurl` | `Adder` and `Grabber` ([the add path](#the-add-path)) |
| `AddLocal` | `addlocalfile` | `Adder::local` ([`addlocalfile`](docs/sabnzbd-tier2.md#addlocalfile)) |
| `Act(Action)` | `mode=pause` and `resume`; `config` `speedlimit` and `set_pause`; `queue` `delete`, `pause`, `resume` and `priority`; `history` `delete` and `mark_as_completed` (of ids); `retry`; `retry_all` | The dispatcher; `retry` and `retry_all` through `retry.rs`, the retrier ([the reads and the history side](docs/sabnzbd-tier2.md#the-reads-and-the-history-side)) |
| `Edit(JobEdit)` | `queue` `rename`, `sort`, `purge` and `delete` with `all` (the same), `change_complete_action`; `switch`, `change_cat`, `change_opts`, `change_script` | `http/edit.rs`: the dispatcher and the store ([the queue and job edits](docs/sabnzbd-tier2.md#the-queue-and-job-edits)) |
| `EditConfig(ConfigChange)` | `set_config`, `del_config` | The config writer ([`set_config` and `del_config`](docs/sabnzbd-tier2.md#set_config-and-del_config)) |
| `ServerStats` | `server_stats` | `http/api.rs` over the `server_day` rows, with [the numbers](#the-server-step-and-the-numbers-m5) |
| `Files`, `Warnings` | `get_files`, `warnings` (and `warnings&name=clear`) | The store ([the reads and the history side](docs/sabnzbd-tier2.md#the-reads-and-the-history-side)) |
| `RotateKey` | `config` `set_apikey` and `set_nzbkey` | `http/rotate.rs` and the config writer ([rotating a key](docs/sabnzbd-tier3.md#rotating-a-key)) |
| `TestServer` | `config` `test_server` | `http/server_test.rs` and `fusenet::check_server`, after the address check ([testing a server](docs/sabnzbd-tier3.md#testing-a-server)) |
| `CreateBackup` | `config` `create_backup` | `http/backup.rs` and `crate::backup` ([a backup](docs/sabnzbd-tier3.md#a-backup)) |
| `Stop(Stop)` | `shutdown`, `restart`, `restart_repair` | `http/process.rs`: the stop of `StopRequest`, which `run` waits on beside the signals ([the stop](docs/sabnzbd-tier3.md#the-stop)) |
| `ShowLog`, `PurgeLogs` | `showlog`, `config` `purge_log_files` | `http/process.rs`, `Logs::tail` and `Logs::purge`; the text is `sab/showlog.rs` ([`showlog`](docs/sabnzbd-tier3.md#showlog), [`purge_log_files`](docs/sabnzbd-tier3.md#purge_log_files)) |
| `Browse(Browse)` | `browse` | `http/process.rs` and `crate::browse` on a blocking thread ([`browse`](docs/sabnzbd-tier3.md#browse)) |
| `Surface(Surface)` | `history` `delete` with `all`, `failed` or `completed`; the five actions of `status` that are not `fullstatus` (`unblock_server` and the four orphan ones); `disconnect`; `watched_now`; `cancel_pp`; `queue` `delete_nzf`; `move_nzf_bulk` | `http/surface.rs`, the dispatcher and the watcher ([the bulk deletes, the orphans and the modes that act on work in progress](docs/sabnzbd-tier3.md#the-bulk-deletes-the-orphans-and-the-modes-that-act-on-work-in-progress)) |
| `Scripts` | `get_scripts` | `post::script::list` of `scripts_dir` ([scripts](#scripts-m11)) |

Every other mode, and every other `name` of `config`, is `{"status":false,"error":"not implemented"}`: so are `pause_pp` and `resume_pp`, which cannot be built until post-processing overlaps the next download ([why](docs/sabnzbd-tier3.md#pause_pp-and-resume_pp)). `GET /metrics` is not a mode: it is row 10 of the router and [its own section](docs/sabnzbd-tier2.md#metrics).

| Item | Role |
| --- | --- |
| `sab::plan(params, presented, credentials, facts) -> Plan` | The whole of it for the handler behind rows 1 and 4: key check, then the mode. `Plan::Answer(SabAnswer)` or `Plan::Needs { need, level }`. The answers are JSON. `SabAnswer::formatted(&SabParams)` writes one in the output the request asked for, which for `output=xml` is the XML of the JSON ([`xml::from_json`](docs/sabnzbd-tier3.md#output-as-xml)), and `SabAnswer::into_response()` adds the headers SABnzbd sends |
| `SabParams`, `Output` | Mode, name, output and flags as `api.py` reads them (`integer` is Python's `int()`, `list` splits a comma list). Only `output=xml` is XML; `text` is JSON, and `XML` is too |
| `required_access(mode)`, `authorize(access, presented)` | The level table as data: `version` and `auth` need no key, `addfile` and `addurl` take the NZB key, and every other mode, a mode 4.5.4 lacks included, needs the full key. `addlocalfile` is level 1 in 4.5.4 and the full key's here, on purpose: it reads a path the caller chose (S-B15). A missing key is `Denial::Required`, anything else that does not open the mode (the NZB key on a full mode, the feed key) is `Incorrect`. Both are 403, `text/html`, a plain body |
| `SabRequest::parse` | The typed request. `status` with any action but `unblock_server` and the four orphan ones is `fullstatus`. A `queue` `name` that is none of the nine actions, and a `history` `name` that is not `delete` or `mark_as_completed`, is the list view, as in SABnzbd. A queue priority that is not an integer is `expects integer value` before any job is read. `addurl` with no `name` is `expects one parameter` |
| `Facts` | The settings, the two keys resolved (the settings hold where a secret comes from, not its value), the absolute work and complete directories, and a `StatusInput` of uptime, pid, pause, the two disks and the warnings |
| `config::get_config`, `config::get_cats`, `status::full_status` | One answer each, with the credential's `KeyLevel`: `api_key`, `nzb_key`, `fullstatus.apikey` and a server's password are in an answer only for the full key, and a password is `**********`, or empty when there is none |
| `queue::answer(facts, &QueueQuery, &QueueView)`, `history::answer(facts, &HistoryRequest, &HistoryView)` | [The queue and the history](#the-queue-and-the-history) |
| `act::Action`, `act::{done, handled, position}` | What the dispatcher is asked to do (a pause, a resume, a speed limit, a timed pause, a delete, a priority, a `retry`, `retry_all` or `mark_as_completed`), and its answers: `{"status":true}`; `{"status":<any ids>,"nzo_ids":[...]}`, which echoes every id of a pause or a resume, and names only the jobs a delete took; `{"position":n}`, which is -1 for a job that is not there. A `history` delete archives unless `archive=0`, and answers `true` for any ids |
| `slot::{Status, Listed, classify}` | The one total function from a job, what the engine says of it and the global pause to its list and one of 12 statuses, all among Sonarr's 16 |
| `LiveProgress`, `JobProgress` | What the engine says right now: whether there is an engine, the speed, and for each job it has its `LiveStage` and bytes done. The dispatcher builds one per request; the handler passes one with no jobs until it exists |
| `edit::JobEdit`, `set_config` with `config_edit::ConfigChange`, `info`, `files`, `retry` | The M9 modes as pure functions: what each reads of a request and the answer it writes. [`docs/sabnzbd-tier2.md`](docs/sabnzbd-tier2.md) |
| `add::{added, not_added, answer, answer_local}`, `Wanted::from_params` | The two add answers, `{"status":true,"nzo_ids":[id]}` and `{"status":false,"nzo_ids":[]}` (a file that is no NZB, and one `no_dupes` discarded), what a request asks for, and `answer_local`, which adds `{"status":false,"error":"file does not exist"}` for every path that may not be read |
| `xml::from_json(json, status_is_element)` | `output=xml`: the JSON of an answer as the XML of `api.py`'s `report` and `XmlOutputFactory`, in one pass that knows no mode. [`docs/sabnzbd-tier3.md`](docs/sabnzbd-tier3.md#output-as-xml) has the root, the item names, and what it does to a key or a character that is not XML |
| `format::{units, units_b, gib2, age, mb2, time_left, percent, kb_per_sec}` | `to_units`, `"%.2f"` of GiB and of MiB, `calc_age`, `format_time_left`, the integer percent, as `sabnzbd.misc` writes them |

`get_config` answers the 305 keys of `misc`, `logging` and the eight notification sections of SABnzbd 4.5.4 with the types of its recording, from a generated table and the settings (and `default_pp` of [`set_config`](docs/sabnzbd-tier2.md#set_config-and-del_config) at the end of `misc`), `categories` with `*` first (from the file when it has one), and `servers`, which is left out when there is none, as SABnzbd leaves it out. A key with no setting behind it is the recorded value; which keys follow the settings is in [the table of Tier 3](docs/sabnzbd-tier3.md#where-each-key-comes-from). A keyword is matched exactly. A section it lacks is `{"config":{}}`. `set_config_default` resets what `set_config` may write ([Tier 3](docs/sabnzbd-tier3.md#set_config_default)).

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
| `local::{open, is_under}`, `Refused` | `open(roots, path)`: an absolute path that canonicalizes under a root, then reached from that root one name at a time, each folder opened in the one before it and none through a link, and the last opened read-only without following a link and without waiting on a FIFO; what opens must be a regular file. Every root the path is under is tried in turn, and on Linux a folder on the way is opened with `O_PATH`, so one that fusenet may search but not list is passed through. `is_under` is the pure rule, by components: a `..` below a root never counts, and `/data/nzb2` is not under `/data/nzb` |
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
- **`addlocalfile`.** The full key's, under `[downloads] local_roots`, opened and judged twice. [`docs/sabnzbd-tier2.md`](docs/sabnzbd-tier2.md#addlocalfile) has the rules, the answers and what the plan left open.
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
  poll["every 5 s, or when watched_now asks: read watch_dir from the live settings"] --> list["list: .nzb and .nzb.gz files, not hidden, not links, at most 4,096"]
  list --> tracker{"Tracker: the same size and mtime since a look a whole window ago?"}
  tracker -->|"no, or the first time"| wait["wait for the next poll"]
  tracker -->|"yes"| add["Adder::watched: a job named by the file, source watched"]
  add -->|"a job, or a duplicate that no_dupes discards"| move["move to added/, numbered if the name is taken"]
  add -->|"no NZB"| warn["one warning row, left in place, read again when it changes"]
  add -->|"the store could not take it"| again["left, tried again at the next poll"]
```

- **When a file is taken.** When it has been at the same size and last-write time since a look at least a window ago, which is the poll's interval, 5 s, for a poll, so a copy that goes on is never taken while it goes on. It is taken 5 to 10 s after it was complete. A file's own mtime is not trusted to be old, because a copy keeps the source's. `watched_now` asks for a look now and another a second later, and takes a file that has been quiet for one second, as 4.5.4 does; a look made soon after a poll takes only what has been quiet for the second, and not what the poll saw a moment ago, because the window is counted from when the file was first seen at its size and time ([the section of M11](docs/sabnzbd-tier3.md#watched_now)).
- **What is a candidate.** A name that ends in `.nzb` or `.nzb.gz` in any case, with something before it and no leading dot (what a copy tool writes under a temporary name), that is a plain file: not a link, a directory or a device, which `lstat` says without following. The first 4,096 in the folder's order are looked at, and what is left is looked at once those have gone.
- **The job.** Named by the file as an upload is (`.nzb` and `.nzb.gz` off, a password in the name taken out, control characters made spaces), in the category the NZB names, else `*`, with `[downloads] default_pp` and Normal, and its `source` is `watched` with the file's name. Whatever the add path does with a hostile name it does here, because it is the same code.
- **A file that is no NZB** is left where it is, with one `warning` row of kind `watch` that names it (escaped and cut), and is read again only when its size or time changes. Moving it aside would hide it from the person who dropped it, and a stalled copy would be lost.
- **A file whose move fails** is not added again: the job exists, the file is marked handled until it changes, and a warning says the move failed.
- **A missing folder** is one warning, written when it first cannot be read and not again until it can be and cannot again. The folder is not made.
- **Settings.** `watch_dir` is read at every look, so a reload that changes or unsets it applies at once. A relative path is relative to the config file and `~` is the home directory, as `complete_dir`.
- **A crash between the add and the move** adds the file again at the next start, as `no_dupes` is for.
- **A file swapped for a link or a FIFO** between the listing and the read is not read: the file is opened with `O_NOFOLLOW | O_NONBLOCK` and judged by its descriptor (`unfollowed.rs`), and is warned about as a file that is no NZB.
- **`added/` that is a link** is followed only when the link's owner owns the watched folder, or is root, and no one else may rename in the watched folder: it has no write bit for group or others, or has the sticky bit (`unfollowed::only_owners_replace`). Under that rule only the owner or root can replace the link between the check and the open that follows it, and either could do worse, so an operator may keep `added/` elsewhere and no other user may choose where its NZBs go. A link that fails the rule, or an `added/` that is no folder, takes nothing, and the move fails with its warning. The file is moved with `renameat` from the watched folder's descriptor into the descriptor of the folder `added/` is or names.

## The indexer client

`src/indexers/` turns an `[[indexer]]` into the two things an app reads: a Newznab feed at `/{id}/api` (and `/api/v1/indexer/{id}/newznab`) and a download proxy at `/{id}/download` (and `/api/v1/indexer/{id}/download`), rows 7 and 6 of the table. `http/newznab.rs` is only their HTTP face; `Indexers` holds the state and `Indexers::feed` and `Indexers::download` take what the route read and answer with an `Answer` (a status, a content type, headers, a body), so a test calls them as plainly as the router does.

```mermaid
flowchart TB
  app["app: Sonarr, Radarr, Lidarr"] -->|"GET /3/api?t=tvsearch&cat=5000&apikey=FEED"| feed["Indexers::feed"]
  feed --> shape["shape: extended=1, ids the caps do not list dropped, id-less movie as t=search"]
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
| `classify.rs` | One function from the status, `Retry-After` and what the body read as to a `Verdict`; `Failure::of`, the table of HP7 of what the app is told; and `Why`, what the web UI is told of the same failure |
| `health.rs`, `limits.rs`, `cache.rs` | The backoff (5, 15, 30, 60, 180 minutes) and each `Hold` with its cause, the rolling counts of `query_limit` and `grab_limit` and what `<newznab:apilimits>` says (`Counter::check` says which is `Full`), and the byte-bounded cache |
| `overview.rs` | What the Prowlarr API and the Indexers page read of each indexer without asking it, and `Overview::standing`, the Indexers row's chip and lines |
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
| The indexer's `url` changed since it listed the release, or the release was listed before fusenet kept the `url` (`release.indexer_url`): the indexer's key would go to the old address | 410, error 300 |
| A copy under a day old in `nzb/` | 200 from disk, a `grab` row with `from_cache`, nothing asked of the indexer |
| The indexer held (a backoff, a limit it said, a refused key) or its `grab_limit` used | 429 and `Retry-After` (a refused key is 403) |
| The indexer answers 404, 410 or error 300 | 404, error 300, the grab failed, the indexer not held |
| 200 with a body that is no NZB | 404, error 300 with the reason, the indexer not held |
| The indexer's error 100 to 199 or 401 or 403 | 403 with its error, and the indexer is held until it is edited |
| A 403 with a page of HTML, as Cloudflare sends in the indexer's place | 502, and the indexer is backed off: its key was not refused |
| 429, or `Request limit reached` | 429 with its `Retry-After`, and the indexer is held until then |
| No answer, 5xx, or a link the client refuses (HP12) | 502, error 900; the indexer is backed off for no answer, not for a refused link |

Decisions the plan left open:

- **A key's place.** The indexer's key is resolved with the settings snapshot (`Snapshot::indexer_keys`), so a reload that changes it applies to the next request, and an edit of an indexer's address or key lifts its hold. A restart lifts a hold for a refused key, because it cannot tell whether the key was changed while the server was stopped.
- **One client for each opt-in.** `allow_private` is a property of the client that is built, so `Indexers` builds two `Outbound` clients, one for each value, and picks one for each request from the settings of that request.
- **Links are the same all day.** A token's `issued` is the start of the UTC day, so an app that asks twice gets the same link twice and the cached answer is byte for byte the same. A link is still good for 30 days from that day.
- **Links follow the address the app used.** `public_url` when it is set; otherwise the scheme and `Host` of the request (`X-Forwarded-*` only from a trusted proxy) with `url_base` only if the request carried it. The link's key is the feed key whichever key asked.
- **Every search asks for every attribute.** `upstream::shape` sends `extended=1` whatever the app asked, because without it an indexer lists only `category` and `size` (NZBgeek and DrunkenSlug leave out `grabs`, the ids and `usenetdate`), and an operator's `additional_parameters` of `&extended=1` is not sent a second time.
- **A search needs caps.** The caps are fetched on first use, and a search for an indexer that cannot give them is the caps' failure (502, 429 or 403), not a request that goes out without them. The caps are kept raw and served as the indexer sent them, apart from the limits: a page holds at most 100 releases, so the served `max` is at most 100 and the `default` no larger than it. A failed refresh serves the old ones.
- **A refused link is no failure of the indexer.** A link that points where the indexer may not reach is a 502 with the setting's name and does not back the indexer off.
- **Which requests count.** A search that reaches the indexer counts against `query_limit` (RSS or not), a download that reaches it against `grab_limit`, takedowns and failures included, because the indexer counts them. The caps fetch, a cache hit and a repeat from `nzb/` count against nothing. The counts are loaded from `indexer_event` at start.
- **A disabled indexer.** Its feed is 503 with error 910; its downloads are 410.
- **Which job names a release.** `Adder::file` asks `release_for_content` for the newest successful grab of the bytes' SHA-256 and writes the release into the job's `release_*` columns (`Store::link_release`), so a job that nobody grabbed has none.
- **The prune.** `Store::prune` runs on the writer after every other command of its batch, so a file an add published a moment ago has its row. It deletes `nzb/<content>.nzb` when no job that is not completed has the content and no grab of it is under a day old, releases older than 30 days that no job points at, events and grabs older than 90 days and warnings past 1,000. A grab it deletes that served an app is added to `grab_pruned`, so `/metrics` still counts it. `Indexers::spawn_upkeep` runs it a minute after start and every hour, and refreshes the caps that are a day old.
- **Where the table is written.** The `[[indexer]]` table is written by the Indexers page ([the Search and Indexers pages](#the-search-and-indexers-pages)) through the config writer, and by hand; Prowlarr's `/api/v1/indexer` is a read of it ([Tier 2](#prowlarrs-tier-2)).

### Hold causes and plain words

The web UI says why an indexer gave nothing, in words a person reads (D4 of the UX plan); the APIs keep the texts apps match. Lanes that word a page use these and nothing else.

```mermaid
flowchart LR
  out["outbound::Error"] -->|"plain(what)"| phrase["plain::Phrase"]
  answer["status + error document"] -->|"run.rs plain_answer"| phrase
  phrase -->|"last_error"| health["Health { failures, hold, last_error }"]
  health -->|"blocked()"| why["Failure.why: Why"]
  reserve["reserve: Counter::check is Full"] --> why
  why -->|"sentence(name)"| search["Search notes, an app's sync line"]
  why -->|"cause()"| test["Indexers: Test failed: ..."]
  health --> standing["Overview::standing: chip, line, limits"]
  failure["Failure.status, .error, .retry_after"] --> api["Newznab and Prowlarr answers, unchanged"]
```

**`src/plain.rs`**, one `Phrase` per kind; `Display` is the sentence, and the caller adds the next step ("Is Sonarr running?"):

| `Phrase` | Sentence |
| --- | --- |
| `NothingAnswers { host, port }` | Nothing answers at {host}:{port}. |
| `NoSuchName { host }` | The name {host} does not resolve. |
| `NoAnswer { secs }` | No answer in {secs} s. |
| `NotTls { host, port }` | {host}:{port} does not speak TLS. |
| `Untrusted { host }` | The TLS certificate of {host} is not trusted. |
| `KeyRefused { text }` | The API key was refused. / The API key was refused: {text}. (any 1xx but 100 keeps the indexer's words) |
| `Answered { what, text, status }` | {what} answered with an error: {text}. / {what} answered with an error (HTTP {status}). |
| `IndexerLimit` | The indexer says its request limit is reached. |
| `Removed` | The indexer has removed this release. (a 404, 410 or error 300 to a grab) |
| `NoApiAtPath { status }` | The indexer has no API at this path (HTTP {status}). Check the API path. (the same to caps or a search) |
| `RequestRefused { text }` | The indexer refused the request: {text}. (errors 200 to 203) |
| `NotNewznab { status }` | The answer is not Newznab (HTTP {status}). Check the address and the API path. |
| `PrivateAddress { subject }` | {subject} is on your own network. Tick Allow private address to reach it. |
| `PrivateForNzbKey`, `NeverReached`, `NotHttp`, `NotAnAddress` | The other refusals of HP12, each with no setting's name |
| `Unreachable`, `TooLarge`, `Unreadable`, `TooManyRedirects` | Could not reach {what}. / {what} sent an answer that is too large. / ... cannot be read. / ... redirected more than 5 times. |
| `WrongLogin`, `TooManyConnections` | Wrong user name or password. / The server refused: too many connections. (NNTP 481/482 and 502, for the news server pages) |

`plain::wait(secs)` says a wait: "1 minute", "5 minutes", "1 hour", "90 minutes", "2 hours". An indexer's phrases say "The indexer" and never its name, so `last_error` stays right after a rename; an app's say its kind ("Sonarr").

**The hold and its cause.** `Health { failures, hold: Option<Hold>, last_error }`, kept in `indexer_state` as `failures`, `disabled_until`, `hold_kind` (migration 005, which reads the holds an older version kept: the largest integer is `auth`, a hold with failures `backoff`, one without `limit`) and `last_error`, which is the plain sentence. The event row and the log keep the raw text.

| `Hold` | Set by | Indexers chip (look) | Line under it |
| --- | --- | --- | --- |
| `Backoff { until }` | no answer, a 5xx, error 900, a page that is no Newznab, a firewall's 403 page | `Failing` (bad) | {last_error} fusenet asks it again in {wait}. |
| `Limit { until }` | a 429 or the limit error | `Limit reached` (wait) | The indexer says its request limit is reached. fusenet asks it again in {wait}. |
| `Auth` | 401, 403, an error 100 to 199; lifted by an edit, a test or a restart | `Key refused` (bad) | {last_error} |

With no hold, `Overview::standing` says `Off` (off), `Limit reached` (wait) when a search or grab limit is used up (its limits line then ends `: none for {wait}`, or `; the indexer counts 100 of 100: none for {wait}` for what `apilimits` reported), `Working` (done) for an indexer with caps, `Test failed` (bad) for one without caps whose last request failed, and `Not tested yet` (wait). A caps request that finds the indexer set up wrong (no API at its path, a parameter refused, a private address) keeps its words in `last_error` and holds nothing (`Health::note`), so the row says `Test failed` and never tests itself again.

**`Why`**, on every `Failure` (`failure.why`), is what the web UI says of a failure; `sentence(name)` is the whole sentence and `cause()` the reason alone:

| `Why` | `sentence("altHUB")` |
| --- | --- |
| `Backoff { wait, failures, error }` | altHUB is failing: {error} fusenet tries again in 5 minutes. |
| `IndexerLimit { wait }` | altHUB says its request limit is reached. Try again in 10 minutes. |
| `KeyRefused { error }` | altHUB refused the API key. (the indexer's own words after a colon, when it gave more) |
| `Own { counted, used, limit, unit, wait }` | altHUB: your limit of 13 searches an hour is used up. It resets in 53 minutes. |
| `Reported { counted, current, max, wait }` | altHUB says your account has used 100 of its 100 searches. It resets in 1 hour. |
| `Off` | altHUB is turned off. |
| `Failed(sentence)` | altHUB: {sentence} (a request that failed and holds nothing: a takedown, a refused parameter, a private address, no NZB) |

A request that fails and sets a hold returns the hold's `Why`, so the search that held an indexer and the next one say the same. `failure_text` on Search and the note of an app's sync (`category_ids`) use `sentence`; Test connection and an add use `cause`. A wait is `plain::wait`, rounded up: minutes under an hour, hours up to a day (`24 hours`), days beyond. "Paused" is the Queue's word for the user's act; an indexer is never paused. Search's Indexer filter labels an indexer with its chip: `(failing)`, `(limit reached)`, `(key refused)`, `(off)`, and `(grab limit reached)` when only its grab limit is used up. Search's notes link where a click mends the cause: `Fix the key`, `Open Indexers` for a backoff or a failure, `See its limits` for the user's own limit or the account's, and nothing for the indexer's own 429.

**A refused grab** is `GrabError::Failed(Refused)`: `Refused::Sources(Vec<Source { indexer, failure }>)`, each copy tried with its `Failure` (and so its `Why`), or `Refused::NotAdded(text)` from the add path. Its `Display` is the text `/api/v1/search` and the UI's 409 have always said.

### Tests

- `tests/indexer_rules.rs` holds the rules that need no socket: every flipped bit and every changed character of a token, base64url in its one spelling, the key found raw and percent-encoded, what each upstream answer means, the backoff steps and each hold's cause and columns, the limits' windows and what `apilimits` reports (which `Full`), each `Why` sentence, the cache's bound and the ids never given out again.
- `tests/indexers_clock.rs` runs `Indexers` in the test's process on a real store and a real fake indexer, with a manual clock: the backoff at 5, 15, 30, 60 and 180 minutes, a limit's window, the 24 hour copy of an NZB, the 30 day life of a link, the caps refreshed after a day, the prune (grab through a link, never add, move the clock past a day, and `nzb/` has no file; a file a job needs stays; the prune and an add in one batch), and each hold's cause, words and chip across a restart. The fake indexer, the HTTP client and the files are real.
- `fusenet-cli`'s `tests/serve_indexer_*.rs` run the whole server as a process against the fake indexer; the README of `fusenet-cli` lists them.

## The aggregate feed and the search

`src/indexers/aggregate/` is one search over every enabled indexer (HP10 of the plan). `/newznab/api` and `/api?t=` answer it as Newznab (rows 5 and 2, the feed key or the full key), `GET /api/v1/search` as a list of Prowlarr's `ReleaseResource` (row 8, the full key), and `POST /api/v1/search` and `/api/v1/search/bulk` grab a release it listed. The Search page of the UI ([below](#the-search-and-indexers-pages)) reads the same search and shows what the others leave out: every copy of a release that several indexers list.

```mermaid
flowchart TB
  req["t=tvsearch&cat=5000 (or GET /api/v1/search)"] --> cands["enabled indexers, best priority first, caps from memory"]
  cands --> route["route: what each indexer is asked, or that it is skipped"]
  route --> first["first page of every lane, at once"]
  first --> merged["Merged: pool, group into posts, committed, horizon"]
  merged -->|"fewer than offset + limit served, and an indexer's page was full"| deeper["the next page of the indexer that sets the horizon"]
  deeper --> merged
  merged --> slice["slice(offset, limit)"]
  slice --> out["RSS with newznab:response, or the ReleaseResource list: each post's best copy"]
  slice --> ui["the Search page: each post with all its copies"]
  merged -->|"no indexer failed"| cache[("merged list, 10 min, 8 MiB")]
  cache -->|"the next page of the same search"| merged
```

| Module | Owns |
| --- | --- |
| `route.rs` | `route(request, caps)`: an RSS request (no text, no id) goes to every indexer that has the function, else as `t=search` with no `q`; a request with ids and no text goes only to an indexer whose caps list one of its ids for the function; a request with text goes to every indexer that has the function or a search |
| `group.rs` | `same_post`: the same title (letters and digits, lower case), poster and group equal where both are known, posted within 2 hours, sized within 1 %, on two different indexers. `Post` is one release with every copy that was listed: its `best` copy, the one with the best priority (a lower number), then the newest, then the lower indexer number, and its `others` in that order. `group` makes the posts: each entry in order of preference joins the first post whose best copy it is the same post as, else starts one |
| `merge.rs` | `Lane` (one indexer's request, page size and next offset) and `Merged`: the pool of what was fetched, the list of posts that were served, and the horizon |
| `caps.rs` | `union_caps`: every function any indexer offers, with every parameter any takes, the standard categories, `limits max="100" default="100"` |
| `find.rs`, `feed.rs` | `Indexers::find` fetches (the lanes, the first pages together, then one deeper page at a time), `Indexers::search_newest` gives the newest N releases in one answer (what the Search page sorts, [below](#the-search-and-indexers-pages)), and `Indexers::aggregate` writes caps or RSS |

The horizon is the newest of the oldest dates of the indexers whose last page was full: a full page may be followed by older releases, so nothing older than it can be put in order yet, and an indexer whose last page was short sets none. A release is served when it is at or above the horizon. `next_fetch` names the indexer that sets it, because only a deeper page of that one lowers it, so a deeper page goes only to an indexer whose last page was full, one page after the other, and an RSS request of Sonarr's (100 releases, one full page from each indexer) costs one query for each indexer.

| Request | Answer |
| --- | --- |
| `t=caps` | The union of the caps of every enabled indexer that gave some, `<server title="fusenet"/>`. An indexer that cannot give caps is left out; when none can, the first one's failure |
| A search | 200 with the releases of the indexers that answered, newest first, `<newznab:response offset total>`, a link of fusenet's own on each (`/{id}/download` of the indexer that listed it, the feed key, a token). A release that several indexers list is one item, its best copy. An indexer that fails is left out |
| A search, and every indexer asked failed | The first one's failure: 429 with `Retry-After` for a limit or a backoff, 502 with error 900 for one that does not answer. Nothing is cached |
| No indexer can answer it (none enabled, or none takes the request's ids) | 200 with no items and `total` 0 |
| `GET /api/v1/search`, and every indexer asked failed | 200 and `[]`, as Prowlarr answers, and a warning in the log |
| `POST /api/v1/search`, a release no search has listed (or an indexer that does not exist) | 404 `{"message": ...}` |
| `POST /api/v1/search`, the NZB cannot be had: a takedown, a page that is no NZB, a grab limit, a backoff, the indexer disabled | 409 `{"message": ...}`, a `grab` row with the error, no job |
| `POST /api/v1/search`, a body that is not an object with a `guid` and an `indexerId` between 1 and 999 | 400 |
| `POST /api/v1/search/bulk` | 200 with the resources of the releases that were grabbed, in the order asked. A release that cannot be grabbed is skipped, and a body that is not a list of releases is 400 |

A grab (`release::grab`) is the in-process version of what an app does with a link: the release is found by its indexer and guid in the `release` table, `Indexers::take` gives its NZB (the copy in `nzb/` from the last day, else the indexer through its backoff and its grab limit, with its `grab` row and event), and `Adder::grabbed` adds the job under the release's title with the release linked (`release_id`, the indexer's name and the title, copied so that history keeps them after the release is pruned), `source` `grab` and `grab_origin` `api_v1`. The job's category is the one `choice::grab_category` picks from the release's number (HP13): the first `[[category]]` whose `newznab` list holds the number, else the first that holds its thousand, else `*`. `release::grab_first` takes the category the UI's per-grab choice names, and the copies of one release in the order to try them ([the Search page](#the-search-and-indexers-pages)): `grab` is `grab_first` of one copy.

**Grouping is a UI feature.** `GET /api/v1/search` and the feeds list one resource or item for each release, the best copy of it (`id`, `guid` and `indexerId` are that copy's), as before copies were kept; the resource has no field for the others, which Prowlarr's has none for either. An app that grabs by `guid` and `indexerId` grabs exactly that copy.

Decisions the plan left open:

- **The horizon is "at or above".** What was served is final: a release that arrives later (a deeper page, or another indexer's) follows what was served and a copy of something served is folded into it, even a better one. Dates never rise down the list, nothing repeats and nothing is skipped; the order of releases that share a second is the order they were served in, and can differ between two searches. Serving only what is newer than the horizon would make the order total, and would cost every full page a second query.
- **A page is full when the document held as many items as were asked for**, unusable ones counted (`Feed::items_in_document`), not when `total` says so. An indexer is asked for pages of its caps' `limits max`, at most 100, and the next offset is the last plus the items that came.
- **A search ends at 30 pages of an indexer or 3,000 releases in all** (Sonarr reads 30 pages). Then every indexer counts as done, and what was fetched is served.
- **A cached page goes when it is too old to be served**: each answer that is kept drops those over their lifetime, and so does the hourly prune.
- **The merged list is cached only when no indexer failed**, so that one that was down is in the next answer. A cached list that already holds the page is answered without a copy.
- **Copies are kept, not dropped.** A release that several indexers list is a `Post`, and the order, the horizon, `total`, `offset` and the cache count posts, so the feed is what the fold kept before copies were grouped: a test holds `group` to a frozen copy of that fold on random lists. The served post's `best` never changes; a copy that arrives after its post was served (a deeper page, or an indexer that was slower) joins its `others`, even when it is the better one, so a page that was read once keeps its best copy and may gain sources. Two listings of one indexer are two posts, unless both are the same post as another indexer's best copy, which then holds them both. The cache's byte count includes every copy.
- **Ties in priority** go to the newest copy, then the lower indexer number, so that the same releases group the same way.
- **An id search skips an indexer** that lists none of the request's ids for the function, and does not fall back to a title search (HP10). `t=search` with ids asks no one.
- **`/api/v1/search` has no tokens.** Prowlarr reads `{tvdbid:81189}` and `{season:1}` out of `query`; fusenet takes `query` as text. `limit` is at most 100 and `offset` is over the merged list.
- **The resource's fields.** `id` is the `release` row's, `categories` are the release's own numbers with the standard names, `sortTitle` is the title's letters and digits in lower case, `fileName` is the title and `.nzb`, and `publishDate` of a release with no date is `0001-01-01T00:00:00Z`. `files`, `grabs` and the ids are what the search listed, so the answer to a grab has them null and 0.
- **A grab has no priority, `pp` or password of its own** and takes the category's and the settings'. A body's other fields are ignored, so a client can send back what it was given.

### Tests

- `tests/aggregate_rules.rs` holds the rules on built release lists: every case of `route`, the union of caps, `same_post` at each edge, which copy each post keeps and that grouping does not chain, the horizon, what the next fetch asks for, that what was served never changes, the caps on pages and releases, and HP10's paging test on catalogs of different density and page size in pages of every size, with dates shared across a page boundary.
- `tests/aggregate_groups.rs` holds the grouping: every edge of `same_post` as a post that has a copy or does not, the order of a post's copies, every order of seven copies giving the same posts, a copy that comes after its post was served, a post whose copies lie on both sides of the horizon, and the feed's identity: the best copies of 400 random lists, and of 400 lists that come in two parts, are what a frozen copy of the old fold kept, with every copy in exactly one post.
- `tests/grab_category.rs` holds the grab default: the exact number, the thousand, the order of the file, and that `*` is never named.
- `fusenet-cli`'s `tests/serve_aggregate.rs` runs the aggregate as a process against up to three fake indexers (`tests/support/fleet.rs`): the caps, Sonarr's test sequence on `/newznab/api` and `/api`, the RSS rule, the best copy by priority and by date, the links, HP10's interleaved paging test with the offsets each indexer was asked for, who may ask, an indexer that fails, the caches, and the indexer's key in no answer, log or database page. `tests/serve_search.rs` holds `GET /api/v1/search` (each field of the resource, the order, `indexerIds`, `type`, the page) and `tests/serve_grab.rs` the grab and the bulk grab: a job that completes with the release's files and a history row that names the release, the category of each kind of number, and each way a grab is refused.

## Prowlarr's Tier 2

`src/http/prowlarr/` answers the reads that Homepage, Homarr, Heimdall, Organizr, Notifiarr and (by a guess) nzb360 make of Prowlarr's API: `GET /api` (row 3, `{"current":"v1","deprecated":[]}`, which Homarr reads to test a connection) and these of row 8, all for the full key (a header, `apikey=` or a bearer token), 401 with no body for anyone else, GET and HEAD alone (the test of every indexer is a POST; any other method is 405 with `Allow`), and 404 for what is not here: Prowlarr's management API (providers and their `fields[]`, applications, backups, notifications, commands, the config) is Tier 3 and is not built. `/ping` is the router's. The search and the grab are `http/search/`.

| Endpoint | What it says, and from where |
| --- | --- |
| `system/status` | `appName` and `instanceName` fusenet, `version` its own, `startTime` the process's start (`Startup::started_at`, so two reads agree), `urlBase` the setting, `osName` and `osVersion` the `ID` and `VERSION_ID` of `/etc/os-release` (`linux` when it has none), `isDocker` whether `/.dockerenv` exists, `databaseVersion` SQLite's, `authentication` `external` for a proxy, `forms` once a password is set and `none` before. `buildTime` is the date .NET writes for one never set, `isNetCore` false, `branch` `main`, `packageUpdateMechanism` `external`, and the rest has the neutral value of the plan's table |
| `indexer` | An `IndexerResource` for each `[[indexer]]` in the order of the file, enabled or not: `id`, `name`, `enable`, `priority`, `indexerUrls` (the address, with the indexer's key masked if its path holds it), `protocol` usenet, `privacy` private, `supportsRss`, `supportsSearch` and `supportsPagination`, `implementation` Newznab, `fields`, `tags` and `presets` empty, `status` while the indexer is held. `capabilities` is the caps the client last got, with Prowlarr's names for the parameters (`tvdbid` is `tvdbId`, `rid` is `rId`, a function the indexer does not offer lists none), and has no limits, categories or parameters until the indexer has been asked. `added` is the date .NET writes for one never set: fusenet keeps no date for an indexer, and no client found reads it |
| `indexer/categories` | The standard tree of `fusenet-newznab`, with its sub-categories |
| `indexerstatus` | The enabled indexers that are held now (`Indexers::overview`). `disabledTill` is the hold's end, 9999-12-31 for a refused key, which only an edit or a test lifts; `initialFailure` and `mostRecentFailure` are the first and the last failed request since the indexer's last good one, from `indexer_event`. A hold the store kept is shown after a restart before anyone asks the indexer |
| `health` | The one check dashboards show: a warning `IndexerStatusCheck` that names the held indexers, an error when every enabled one is held. An indexer that is switched off is not counted |
| `indexerstats` | Per indexer with events in the dates asked for (`startDate`, `endDate`, narrowed by `indexers`, `protocols` and `tags`), as Prowlarr counts its history: queries, RSS syncs, caps checks (its auth queries) and grabs, and the ones that failed; `averageResponseTime` is the mean of the searches and RSS syncs that have a time, `averageGrabResponseTime` that of the downloads. By user agent and by host, caps checks left out. `hosts` are the addresses the apps came from, which is what `indexer_event.host` keeps. Only events of indexers that are still configured count |
| `history` | The `indexer_event` rows a page at a time (`page`, `pageSize` 10 by default and at most 1,000, `sortDirection`, `eventType` 1 to 4, `successful`, `indexerIds`; the sort key is always the date, and a `downloadId` matches nothing). A record says who asked (`source`, `host`), how long it took and, if it failed, why |
| `tag` | An empty list: fusenet has no tags |
| `indexer/testall` | A POST. Every enabled indexer is asked for its caps, all at once, after its hold is lifted (and the lifting kept in the store); 200 with a `{id, isValid, validationFailures}` for each when all answer, 400 with the same list when any does not, as Prowlarr answers. The asking counts against no limit and is an auth query in the history |

```mermaid
flowchart LR
  req["GET /api/v1/indexerstatus"] --> over["Indexers::overview(snap)"]
  over --> mem["runtime: caps, health.blocked(now)"]
  over --> first["first look: ready() loads indexer_state"]
  over --> span["held: Store::failure_span from indexer_event"]
  mem --> res["Status, IndexerResource, Check"]
  span --> res
  res --> out["JSON, no request to an indexer"]
```

No read sends a request to an indexer: a dashboard that polls every few seconds must not cost the indexer one. The counts, the history and the failures are `indexer_event` rows (`store/events.rs`), which the client writes for each caps fetch, search and download that reached an indexer; a repeat served from `nzb/` is no request to it and is in none of them, so the grabs are the ones the indexer's own grab limit counts. The rows are kept 90 days. The store keeps the counts of all of them in memory: a read counts the events that are new since the last one, and every one again after the hourly prune deleted some. A request with dates reads the events of those dates, by `indexer_event_at`.

Decisions the plan left open:

- **`/indexer/{id}`, `history/since`, `history/indexer`** are not in the plan's Tier 2 row and are 404.
- **A date parameter** is read as ASP.NET binds one: `2023-11-14`, or `2023-11-14T22:13:20`, with a fraction of a second and `Z` or `+hh:mm` (no zone is UTC), and a date-only value is the start of that day. A parameter that cannot be read (a date, a page, a flag, a list of numbers) is 400 with a `{"message": ...}`.
- **`POST /api/v1/search` takes `indexerId` as the digits in a string** as well as a number, because Organizr's page script builds its grab from `url.split(",")` and so posts `"indexerId":"3"`.
- **The null of a reference.** `message` and `status` of an `IndexerResource` are null when there is nothing to say: the OpenAPI cannot mark a reference nullable, and the shape file says so.

### Tests

- `tests/prowlarr_shape.rs` proves the comparator of `tests/support/prowlarr_shape.rs` over `tests/shapes/prowlarr-v1.toml` (every field and JSON type of the 14 Tier 2 answers, written from Prowlarr's OpenAPI at commit a5cc0a70c556): the file holds the endpoints of the plan's row and no others, a right answer matches, and removing any field, adding one, giving a value another JSON type or nulling one that is not nullable is caught for every endpoint, with dates, 32 and 64 bit integers and enums checked at their edges.
- Unit tests in `src/http/prowlarr/` and `src/http/date.rs` hold the reading of the parameters and of dates (every form a client sends, and what is refused), the per-indexer counts and averages, `history`'s query and records, the health check and the `os-release` reader.
- `fusenet-cli`'s `tests/serve_prowlarr_*.rs` run the whole server against fake indexers: `system` (the meta row, status, tags, Tier 3 as 404), `indexers` (the list, caps, categories, an indexer that is backed off or refused, the same after a restart, health), `events` (stats and history against what the apps asked), `testall`, `shapes` (every endpoint of the shape file asked with data in it, and a check that it asked them all), and `clients` (what Homepage, Homarr, Heimdall, Organizr and Notifiarr read, from their source). The README of `fusenet-cli` lists them.

## The queue and the history

`queue::answer` and `history::answer` are pure functions of the rows, the engine's `LiveProgress`, the time of the request and the numbers measured. `http/read.rs` reads what they take from the store, the rows of one answer in one read transaction: Sonarr reads the queue and then the history, and a job that left the first must be in the second even when it finishes while the second is read. The handler and the conformance tests call the same two functions.

| Where | Rule |
| --- | --- |
| Which list | A grabbing job, and a waiting, held or active one the engine has not finished downloading, are in the queue. A finished job, and an active one in a server step or whose live stage is verifying, repairing, extracting, moving or running, are in history, the last at its top and counted in `ppslots` |
| Status | `Grabbing`, `Queued`, `Paused`, `Downloading`, `Fetching` in the queue; `Verifying`, `Repairing`, `Extracting`, `Moving`, `Running`, `Completed`, `Failed` in history. A job paused itself is `Paused`. A global pause leaves the rest `Queued`, and a `Force` job `Downloading` (T6). A held job is `Queued` with a `HELD: ...` label, and a waiting job with no engine says `HELD: no news server configured` |
| Header | `paused` and `status` follow only the user's pause. The sums (`mb`, `mbleft`, `size`, `sizeleft`, `noofslots_total`) count jobs that are not paused, and `Force` ones. `noofslots` is the queue's length, or the number of jobs that matched under `search` or `nzo_ids` |
| Filters | `search` (a part of the name, any case), `cat` or `category`, `priority`, `status`, `nzo_ids` (comma lists, matched exactly), `start`, `limit` (0 is all) and `finish` as `start + limit`. History adds `failed_only`, `archive`, and `last_history_update`, whose current value answers `{"history":false}`. A history `limit` of 0 or over 1,000 is 1,000 |
| History `name` | The folder, so the arrs' ancestor match finds it even when the folder is `name.1`. `storage` is the final folder for a completed job, the engine's work directory for a failed one, the final folder for one that failed in its server step, and null for a failed fetch |
| A grabbing slot | `filename` is `Trying to fetch NZB from <link with its key values blanked>`, `labels` has `WAIT <n> sec` between tries, and `priority` is a string like every other (SABnzbd sends an int there, which Notifiarr cannot read) |

Decisions the plan left open: a slot's `script` is the job's script, or `None` ([scripts](#scripts-m11)); `avg_age` is `-`, because it is the age of the posts and no row keeps it; `duplicate_key` (in history) is the series key of the job's name, `show/1/1` for `Show.S01E01.720p`, and null for a name that names no episode, and `password` is null; the history header's `total_size`, `month_size`, `week_size` and `day_size` are the bytes the servers sent, from `server_day` ([the numbers](#the-server-step-and-the-numbers-m5)); `index` is a slot's place among those that matched; a failed job that has an NZB and no work directory, a duplicate that `no_dupes` failed, has the work directory it would have had as its `storage`, as 4.5.4 names the incomplete folder; and a failed job's `stage_log` has the two entries 4.5.4 writes for a failed download, `Source` (the file or the link as it may be shown) and `Download` (the message `fail_message` has), whether the engine failed it, its link gave up, or its NZB file was lost. A duplicate that `no_dupes` failed has none, as in the recording.

## The UI

The UI is server-rendered: askama pages, [htmx](static/VENDOR.md) 2.0.11 with its SSE extension, one stylesheet, and one page script. There is no Node at build or run time, no web font, no framework CSS and no inline script or style, so the CSP `default-src 'self'; script-src 'self'; frame-ancestors 'self'; base-uri 'none'; form-action 'self'; object-src 'none'` holds on every page. Spike S6 chose it ([`docs/web-server/spikes.md`](../../docs/web-server/spikes.md#s6-ui-bake-off)). It is M8's foundation: the shell, the assets, sessions and CSRF, the live stream, and the Queue page as the first page that uses them all. History, Search and Indexers are built ([below](#the-search-and-indexers-pages)), and so are [Settings and System](#settings-and-system) and [the Series pages](#the-series-pages); Settings' Import and System's Log and Orphans are [there too](#import-log-and-orphans).

```mermaid
flowchart LR
  r["row 15: GET and POST under /queue, /history, ..."] --> h["ui::handle"]
  h --> host["Host check"] --> who["who? (session, bypass, proxy user)"]
  who -->|nobody| login["303 /login, or /setup; 401 + HX-Redirect for htmx"]
  who -->|GET| pages["pages::of(path) -> a template extending app.html"]
  who -->|POST| gate["guarded_post: same origin, then the visitor's token"] --> act["queue::run"]
  act --> disp["dispatcher / store"] --> hub
  pages --> hub["Hub::refresh -> QueueState"]
  hub -->|frames, once a second| sse["GET /native/v1/events"]
  s12["row 12: GET /static/{hashed name}"] --> assets["assets.rs"]
```

| Where | Owns |
| --- | --- |
| `static/` | `app.css`, `app.js`, `icon.svg`, and the two vendored files with their `VENDOR.md` (version, source URL, checksum, licence). All are built into the binary |
| `templates/` | `layout.html` (the document: `htmx-config` meta, icon, stylesheet), `app.html` (extends it: navigation, account menu, scripts, the token), one template for each page, and `queue_macros.html` for the pieces more than one template prints |
| `http/ui/assets.rs` | Row 12. Each file is served as `{stem}.{16 hex digits of its SHA-256}.{ext}` with `Cache-Control: public, max-age=31536000, immutable`, an `ETag` and a 304 for a matching `If-None-Match`. A browser that takes gzip (`Accept-Encoding`, a weight of 0 refuses) gets the file gzipped once at start, with `Content-Encoding: gzip` and an `ETag` of its own; every answer carries `Vary: Accept-Encoding`. Pages are never compressed: each carries its CSRF token (BREACH). No session, no `Host` check. `Assets::all().name(File::Css)` is how a template learns a name |
| `http/ui/chrome.rs` | `Chrome`: what every template reads of the site around its page (links' prefix, the file names, the navigation with the current entry marked, the token) |
| `http/ui/notice.rs`, `http/ui/fmt.rs` | [The kit](#the-kit-what-a-page-applies): `with_notice` and `Kind` for a notice from a handler, and `category_label` and `path_breaks` with the formatting of sizes and times |
| `http/ui/csrf.rs`, `http/ctx.rs` | The token, and `Ctx::guarded_post`, the one gate of a state change |
| `http/ui/pages.rs`, `mod.rs` | Which page a path is (`pages::of`; `/settings` and `/system` are redirects to their first page), and `Visit` (what a page needs of its request, owned, so that it can wait). A trailing slash is taken off with a 308, and an address that is no page is the styled Not found in the frame for a signed-in browser (a GET that accepts HTML; the router sends it to the UI), and the router's plain 404 for anything else |
| `http/ui/search/`, `http/ui/indexers/` | The Search and Indexers pages: [below](#the-search-and-indexers-pages) |
| `http/ui/settings/`, `http/ui/system.rs`, `http/ui/system/` | [Settings and System](#settings-and-system): the forms of News servers, Categories, Downloads and Security, the System page, and [Import, Log and Orphans](#import-log-and-orphans) |
| `import.rs` | The server's side of Import: where an uploaded file waits, how it is read, and what the config writer does with it |
| `store/narrate.rs` | The INFO line of each event in a job's life, written where the store changes the job's stage |
| `http/ui/queue/` | The Queue page: `model.rs` (the state, `build`, `diff`, pure), `view.rs` (askama), `mod.rs` (the page and the buttons) |
| `http/ui/history/` | The History page: `model.rs` (`Filter`, `Entry`, `Listing`, pure), `view.rs` (askama), `mod.rs` (the page and the buttons) |
| `http/ui/series/` | The Series pages: `model.rs` (`Line`, `Hit`, `Show`, `Season`, `Episode`, `State`, pure), `view.rs` (askama), `mod.rs` (the pages, the fragments and the buttons). [Below](#the-series-pages) |
| `http/ui/home.rs`, `home/model.rs` | [Home and More](#home-and-more): `model.rs` is what the five parts say, pure |
| `http/ui/hub.rs`, `events.rs` | The live queue for every browser, and `GET /native/v1/events` |
| `calendar.rs`, `http/calendar.rs` | [The calendar feed](#the-calendar-feed): `entries`, `write` and `tag`, and the handler of `/calendar.ics` |
| `http/pages.rs` | The pages with no visitor: login, first run, a refused `Host`. They extend `layout.html` too |

### Sessions, CSRF and the headers

- A session is the cookie `fusenet_session` (`HttpOnly; SameSite=Strict; Path=<base>`, `Secure` when `public_url` is https or a trusted proxy says so), 30 days idle or 90 days old at most. The database keeps its SHA-256. **Log out everywhere** (`POST /logout/everywhere`) deletes every session, this one too; a password or key change does the same. A session row also keeps the digest of the keys and the password hash it was made under (`session.credentials`): the login's snapshot, or the live one after a change. It opens nothing once the live digest differs, so a login that checked the old password while the password changed gets a cookie that opens nothing, and a session made before fusenet kept the digest logs in again once.
- Every state change a visitor makes through the UI needs two things: an `Origin` or `Referer` that names this host (a request with neither passes, since it is no browser's cross-site post), and the visitor's token. The token is `HMAC-SHA256(api_key, "fusenet-csrf-1" | identity)`: nothing is stored, a page that stays open across a restart still posts, and a key rotation ends every token. It goes in the `X-CSRF-Token` header (the `<body>` has it in `hx-headers`, so htmx adds it to every request, and the script's `htmx.ajax` too) or in a form's `csrf` field (the logout forms). Calls by key carry no cookie and are exempt.
- A visitor with no session is sent to `/login?next=<path>`: the path of the page asked for, or for htmx the page it was on (`HX-Current-URL`), or for a form its `Referer`, on this host only, and never the query (a key can ride in it). The first page (`/`) is not carried. The login goes to `next` only when `ui::landing` passes it: a page of this site under the base the client used, no query, no `//`, no backslash, no control character. `/login` says "Your login ended. Log in again to continue." when it has one and the browser sent a session cookie (a session that ended, not a first visit), and `/login?bye=1`, where a logout goes, says "You are logged out." A wrong password says how to reset it: "run fusenet auth set-password on the server". A page whose stream finds the session ended goes to `/login?next=<its path>`.
- A post by htmx with no session gets 401 and `HX-Redirect` to the login, because a redirect would be followed and the login page swapped into the page. A form gets the 303.
- Every page has the CSP above, `X-Frame-Options: SAMEORIGIN`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin` and `Cache-Control: no-store`. `<meta name="htmx-config">` sets `allowEval` and `includeIndicatorStyles` to false: htmx would otherwise inject an inline `<style>`, which the CSP blocks. With `historyCacheSize` set to 0 and `refreshOnHistoryMiss` enabled, Back and Forward over a filter reload the page. The script removes the current path htmx saves in tab storage. On browsers with the Navigation API, it remembers up to 64 scroll positions by opaque entry key. The filter remains in the browser's address and navigation history.

### The live queue

```text
  store rows (when the writer has committed) ┐
  dispatcher's Board ────────────────────────┼─► model::build ─► QueueState ─► diff ─► Frame
  free space, speed limit ───────────────────┘     once a second while a stream is open, or on a page view
```

A row has a **fixed** part (name, category, priority, status, notes, size) and a **live** part (bytes done, speed). `diff` against the frame before says what changed:

| Change | Sent as |
| --- | --- |
| A fixed part changed | That row, as markup with `hx-swap-oob="true"` |
| A job left | A `gone` message, JSON `["id", ...]`, which `app.js` acts on by removing each row that is still there (an htmx delete of a row that is already gone is an error in the console, and the page's own Delete has taken it away) |
| A job joined | A `beforeend:#queue` block of rows, with `hx-swap-oob`, wherever the job is in the order |
| A row changed place (a priority change, a move, a job that joined anywhere but the end) | A `place` message, JSON `[["id", "after-id" or null], ...]`: no markup. `app.js` moves each row it has, in order, after the row named (first for `null`). The rows that keep their order are a longest run that is in the same order before and after (`model::placements`), so a move of one row is one step, in a queue of 3 or of 3,000 |
| The pause or the notices changed | `#queue-controls`, with `hx-swap-oob="true"` |
| A live part or the header changed | One JSON message, `{speed, left, size_left, free, rows: [[id, permille, percent, done, speed, eta]]}` |

**A paused job keeps its place** on the page that paused it, so that Resume is where Pause was, though the dispatcher's order puts the job that runs above it. `app.js` keeps the server's order beside the list (`order`) while a row is held out of it (`pinned`), applies each `place` to that order, and puts the other rows around the held one. The row goes where the server has it when it is resumed, and when any row is moved or given a priority, since a move is an answer about the server's order. A list that is sent whole (`merge`) keeps the held rows where they are. The answer of Move to the top and Move to the bottom is an ok notice that says where the job landed.

One frame is built for all streams, and the numbers are encoded once. A stream gets the frame's delta only when it has the frame before; otherwise (it just connected, or lagged: a `watch` keeps the newest only) it gets the whole state. The page takes from it what differs: a row and the controls carry `data-rev`, a digest of their markup but for the numbers that move, and `app.js` (`merge`) keeps each piece whose digest is the same, so the list the user is clicking in is not replaced. A page that was just made carries `rev`, a digest of the queue it was made from, in the address of its stream, and is sent the numbers alone when the queue is still that. It is trusted for the first stream only: a browser that comes back says so with `Last-Event-ID`, and `app.js`, which makes the `EventSource`, leaves `rev` out of the address of every stream it opens after the first. The page can also change before its stream has said a thing, by the answer to a button, and then that stream is given up for one without `rev`. Every event of the Queue's stream has the number of its frame for its id, and the answer to a button has the number of the frame it is of (`X-Frame`): an answer that is no newer than what the stream told changes nothing in the list, and what it says to the person is said all the same. A pause that is in no newer frame holds no row. A page that finds its order is not the server's opens its stream anew, which is the one way to the true list. So each reconnect sends the whole list, about 65 kB for 40 jobs and 1.6 MB for 1,000 (known). A stream checks every 5 s that the keys and the password are as they were, and reads its session when one was deleted (`Store::session_ends`, kept like `job_changes`) and every 5 minutes, which also keeps the session of a page that stays open fresh; it ends when they are not good. Nothing runs with no stream open, and the rows are read again only when `Store::job_changes` moved: a counter of the commits that changed a row of `job`, which temporary triggers of the writer's connection keep (what the servers sent, a warning or a session do not move it). Rows carry no htmx attribute (their Pause and Resume are `data-post`, posted by one listener, and their More button opens the page's one menu, `#row-menu`), because htmx sets up every attribute again each time a list is swapped in, and the menu of a row was a dozen elements.

`app.js` writes numbers with `textContent` and `<progress>.value`. It builds no markup. A status text, a colour or a width never comes from a number: the fixed part changes and the row is sent again.

### Home and More

`/` is Home: five parts in one order, each a heading that leads to all of it, with its count, and its rows. A part with nothing in it is its heading and 0.

| Part | Lists | Leads to |
| --- | --- | --- |
| Downloads | the jobs that are worked on, up to 5, and with fewer than 3 of them the next of the queue, so that a paused one is seen; the count is of the whole queue | `/queue` |
| Needs attention | `attention::notices`, as System; the count in the navigation is of the same read, and follows on Home alone: on any other page it is as old as the page (known) | `/system/status` |
| Arrived | the episodes and movies whose first file came in the last 7 days, 4 rows | `/history` |
| Coming | the monitored episodes that air and the movies that come out in the next 7 days, 6 rows. A day with no time stays until it is over in New York (`domain::is_day_ahead`), as on Upcoming | `/series/upcoming` |
| Wanted | a link for the episodes and one for the movies | `/series/wanted` |

- **One row for all of them.** A name with when at its right, over what is known of it. A row has two lines whatever is in it. The episodes of a season that came within 12 hours, or air at one moment, are one row (`S01E01-E08`, `8 episodes`).
- **When, as a person says it.** `<time data-week>` is `2 h ago`, then what every page says of a day (`data-day`): `Yesterday`, `Tonight 9:00 PM`, `Tomorrow`, `Thursday` for one of the next six days, and else the date. One with no `data-ts` is a day, the same day everywhere: a movie, or an episode with no time.
- **Live.** Its stream (`?page=home`) is sent the numbers of the jobs, and a `home` event when the queue or history changed. The page's one poller hears it, and asks every 20 seconds too, for a file that is imported or a server that fails changes nothing in the queue. It names the jobs the page shows and a digest of each part (`/?jobs=…&seen=…`), and is sent the parts that differ, out of band, or 204.
- **Nothing moves under a finger.** A job that ended keeps its row, with Completed or Failed, until another takes it (`model::slots`).
- **What it costs.** `Store::week` and `Store::wanted_shows` are its two reads beside those of the Queue page, and run while the hub looks at the queue. Each statement walks an index of what it lists. **Measured** in one session with 50,000 jobs in history, 200 shows of 100 episodes of which 200 arrived and 200 come, 200 movies, release build, load 3 to 6, Framework 13 in `powersave`, medians of 200 (server) and 20 (Chrome at 390 pixels, 4x CPU throttle):

| Queue | Server, Home and Queue | Page loaded, Home and Queue | Size, Home and Queue |
| --- | --- | --- | --- |
| 20 jobs | 1.4 ms and 0.8 ms | 49 ms and 64 ms | 7.5 KB and 45 KB |
| 300 jobs | 1.8 ms and 1.5 ms | 60 ms and 204 ms | 7.5 KB and 467 KB |

The server's extra is the 400 rows it reads to count and group them. A poll that finds nothing is 1.4 ms.

A phone's navigation has six places. `Nav::is_under_more` names the ones that are under its last, More (`/more`): History, Settings and System. More carries System's count, and `aria-current="true"` while the page is one of the three. A wide page's rail has them all, and no More.

### The calendar feed

`GET /calendar.ics?key=` is the monitored episodes of watched shows and the days in cinemas and at home of monitored movies, from 30 days back to 365 ahead, as iCalendar (RFC 5545). Upcoming has **Subscribe**, which opens the calendar of the device (`webcal:`), and **Copy link** (`templates/calendar_macros.html`, `http::calendar::link`), whose address the page does not show, as it holds the key.

- An event's `UID` is made of TVmaze's or TMDB's id, so a date that moves moves its event. An episode with a time is a moment in UTC, one without and a movie are whole days. No event makes a person busy.
- Its `URL` is the page of the show or movie, only when `[web] public_url` is set.
- The answer has a weak `ETag` of what the events say, without when each was read, so a show's daily refresh is still a 304. A client keeps its copy and asks each time (`private, no-cache`).
- It is made for one request at a time, and answers that are sent at once share one text (`calendar::Feed`): the link is in the hands of a calendar service, and a flood of requests by it leaves the store's readers to the pages. It has at most 20,000 episodes, the soonest.
- The key opens nothing else, and no other key and no session opens the feed. A new one (Settings, Security) closes the old link and ends no session. The log blanks it as every `key=`. A phone that polls the old link is written down once a day for each address.

A bulk action accepts up to 1,000 distinct job IDs. A larger selection is rejected
before any job changes. Priority changes share one transaction and follow selection
order, just as if the priorities had been set individually. The notice counts
jobs still in the queue when the action reaches them.

### Adding an NZB from the Queue page

Add NZB is the Queue page's first control: a button in the page's header that opens the file picker (`.nzb` and `.nzb.gz`, several files at once), and a drop of files anywhere on the page does the same, with a dashed frame and "Drop NZB files to add them" while the files are over it. **Link or options** is a disclosure beside it with one form: the link field, then the category, the priority, the password and the name, and **Add link** under them. A link is a job that fetches its NZB, as `addurl` is. The files that Add NZB sends take the same options, and the form is empty again after each add, because it is out of sight.

```mermaid
sequenceDiagram
  participant P as app.js
  participant U as POST /queue/upload?name=…&cat=…
  participant A as Adder::file
  P->>U: the file's bytes as the body, X-CSRF-Token, the page's Origin
  U->>U: session, same origin, token (guarded_post), then the body to nzb/tmp/, 100 MiB
  U->>A: the staged file, its name, the category
  A-->>U: a job, or why not
  U-->>P: one sentence (200 "Added", 422 Not an NZB…, 413, 409, 400)
  Note over P: shows "name: sentence"; the row arrives by the stream
```

- **One request for each file**, in order, so a refusal is one file's and each file has its line. The body is the file itself and not a multipart form: the session and the token are checked before a byte of the file is read, which a multipart body cannot do (`/api` reads its body first because it cannot know the caller before it has the key). `http::body::stage_body` streams it into `nzb/tmp/` under a random name, held to `UPLOAD_CAP` (100 MiB, the cap of `/api`'s file parts) by its length when it says one and by the bytes read when it does not, and removes the file whatever the answer.
- **The same add as `addfile`.** `Adder::file` gets the staged file, the name (`name=`, which names the job as an upload's file name does: both extensions go, and it is never a path) and `Wanted { cat }`. `cat=` is the select's value; empty is no category, which the NZB's own `category` or `*` decides, and a name the settings lack is `*`, as for the API.
- **The answer is text.** `reply::message` sends one sentence as `text/plain`, with `nosniff`: `Added`; `Not an NZB: …` or the gzip error (422); `The NZB is over 100 MiB once unzipped.` or `That file is over 100 MiB.` (413); `A duplicate of a job that completed, so it was not added.` (409); a request with no `name` (400). The script writes `name: sentence` with `textContent` into one `<li>` of `#upload-results` for each file, so a hostile file name is text. A file larger than the page's `data-max` is refused by the script without a request.
- **The page's script** sends with `fetch` (`redirect: 'manual'`, so a session that ended is a 303 the script sends to the login, not a login page read as an answer). It sets no inline handler: the button, the picker and the drop are `addEventListener` in `app.js`, and the drop's are on `document`, so a drop anywhere counts.

The Queue and History markup and the event stream omit saved archive passwords.
Opening an eligible dialog retrieves its first password with a signed-in,
CSRF-protected POST to `/queue/{id}/password` or `/history/{id}/password`. The
response has `Cache-Control: no-store`. Closing the dialog clears the field. The
SABnzbd API keeps its existing password fields.

### The History page

On an inner phone screen, one open job can sit beside the list. The native
disclosure stays in the DOM through a resize. The **Newer** and **Older**
controls stay on the current page. An alert or job linked to a watched
title also opens its Activity timeline. The read in `store/activity.rs`
joins the latest searches and grabs in one snapshot. Search samples keep
up to three redacted examples under the same retention as their search.

Links to `/history?job=<id>#job-<id>` select the correct tab and page and open the job details. The store counts newer rows in the same snapshot it uses to fetch the page. The live list follows the target across page boundaries and respects a panel the reader has closed.

`GET /history` reads one page of `store.history` through the filters of the address (`search`, `category`, `failed=1`, `archived=1`, `page`), 50 rows at a time, newest first: the order of `mode=history`, and the same query, but for Find. Find means the same here as on the Queue and on Search: every word is somewhere in the name, in any order and case (`HistoryQuery::words`), where the API's `search` is one text (`HistoryQuery::search`). The rows are finished jobs only. A job in its server step (verifying, repairing, extracting, moving) is on the Queue page, as it is there while the engine downloads it, and comes here when it ends. A page past the last is the last, a category that is no name matches nothing, and anything else that makes no sense reads as the default. The form is a plain `GET` that htmx upgrades: on submit or change it fetches the address, swaps `#history-results` (`hx-select` of the full page, so the answer to a history-restore request is a page too) and pushes the address.

| Button | Posts | Does |
| --- | --- | --- |
| Check availability | `/history/{id}/availability` | Checks a sample of payload articles on idle servers, returns only counts, and yields to a new download. See [Recover a failed download](../../docs/library-and-automation.md#recover-a-failed-download) |
| Retry (a failed row) | `/history/{id}/retry` | `Retrier::retry`, as `mode=retry`: a new job under a new id, which the Queue page shows. A job that has not failed or whose saved NZB cannot be verified returns 404. A work folder that cannot be discarded returns 409. A job whose archive needs a password asks for it first, in a dialog that names the job and holds the password it tried |
| Archive | `/history/{id}/archive` | `delete_history(Removal::Archive)`: the row is in `archived=1`. Not offered in the archive |
| Delete | `/history/{id}/delete` | `delete_history(Removal::Delete, Files::Leftovers)`: a failed job's work folder is discarded, and every published folder stays |
| Delete and its files | `/history/{id}/delete/files` | `delete_history(Removal::Delete, Files::Delete)`, after the page's confirmation |
| Retry all failed (N) | `/history/bulk/retry?<filters>&counted=` | `Retrier::retry_each`: the new jobs take the places of the old in one write, and the links among them are due a second apart. A job that needs a password is not counted, and the question says how many those are |
| Delete all failed (N) | `/history/bulk/failed?<filters>&counted=` | Delete, for each, 500 at a command |
| Remove completed (N) | `/history/bulk/completed?<filters>&counted=` | The same with `Files::Keep` |

**The bulk acts take the jobs they counted.** Each counts what the filters show on every page of the list, and is not there when that is nothing. `Store::count_history` gives the number with the time the last of them finished and a digest of which they are, the button posts it back (`counted=`), and `Store::counted_history` gives the ids only when they are the same jobs still. Otherwise the answer is 409 and nothing is done. A job that finished after the count is not taken, and does not stop the act. The button goes with the jobs, so the focus moves to More, or to the count where there is no More (a wide page, an empty list).

A row of a job that ran a script also holds the script's output, closed behind a `<details>` summary that says `Script: ` and the line history shows, and open as a `<pre>` of the log (the end of what the script wrote, 64 KiB at most; the Scripts (M11) section says where it is kept). A swap of the list by a `history` event closes it again. A button answers with nothing, which takes its row away, and a form that posts without htmx goes back to `/history`. The buttons are `data-post` and the page's one `#row-menu` (`data-area="history"` is the path they post under), as the Queue's are.

**Live.** The stream of this page is `/native/v1/events?page=history&seen=N`, where `N` is the history counter (`last_history_update`) the list was read at, read before the list. The hub reads the counter whenever it reads the job rows again (every move that changes history changes a `job` row in the same commit), and a change of it is a frame. A History stream is sent one event, `history` with the counter as its data, when `N` is not the counter now (at once, so a job that finished between the page and the stream is not lost) and each time it moves, and no markup of the queue. The page's hidden `<i hx-trigger="sse:history">` then fetches its own address, the one its filters and page make, and swaps the list, so what a visitor sees is what a reload would show, and the same list code makes both. The list says at which counter it was read (`data-seen`), so a change that was told while it was being fetched is fetched after it. A swap moves nothing the reader looks at: `hold` in `app.js` notes the rows on the screen, and scrolls so that the first of them that is still there keeps its height, with what was open in the list open again. At the very top it holds nothing, and new rows come in. The line a Retry leaves asks `/history/{id}/ended` on each event: 204 while the job runs, then nothing with a notice that says how it ended, whatever the list shows. Nothing is rendered for a stream, and a Queue stream is sent no `history` event.

Times are `<time datetime data-ts>` with the server's UTC text, which `app.js` writes in the visitor's own time (`textContent`, also for each row htmx swaps in).

### Settings and System

Settings has nine pages (`/settings/servers`, `indexers`, `categories`, `downloads`, `series`, `notifications`, `apps`, `security`, `import`); the Indexers page owns `[[indexer]]` and is [below](#the-search-and-indexers-pages). `/indexers`, where it was, answers 308 to `/settings/indexers` with the query, for any visitor, before the session is checked. The Apps page is [its own section](#connecting-apps-m10). System has three: `/system/status` (health, warnings and about are sections of it), `/system/log` and `/system/orphans`. A tab is a page that exists: there is no stub. On a phone the tabs are one line that a finger moves, which the script starts at the current one; with no script they wrap.

#### Import, Log and Orphans

```mermaid
flowchart LR
  f["a file"] -->|POST /settings/import/upload| w["import/&lt;token&gt;, private, one use"]
  w --> r["zip: Prowlarr backup, else sabnzbd.ini"] --> p["plan against the writer's file: the two lists"]
  p -->|Import| a["claim the file, plan again, apply_to on the writer's thread, remove it"]
  log["GET /system/log"] --> t["Logs::tail, setup token out, redacted: the newest 500 lines, a level on each"]
  orph["GET /system/orphans"] --> d["Dispatcher::orphans, each folder measured and named by its NZB"]
```

- **Import** uses `fusenet-import`, the crate of `fusenet import`. The upload is a multipart form that htmx sends with the visitor's token in a header, so the gate checks it before a byte of the file is read; `http::body::stage_form_file` streams the first file part into `<data_dir>/import/` (mode 700, the file 600, named by 32 random hex digits, 100 MiB at most). A file that starts with `PK` is read as a Prowlarr backup, the database copy made under `import/` too, and any other as a `sabnzbd.ini`. The page shows the importer's own two lists (`Would import N`, `Not imported N`) in the page's words (each `Line`'s `label` and `detail.web`: the names the pages of Settings use, no key of `config.toml`), an unticked box for each `Group` the file differs in (`replace_secrets`, `replace_folders`, `replace_categories`, `replace_downloads`, `replace_sources`) that re-plans when ticked, and **Import**, which asks first when it replaces anything, naming what ("This changes your fusenet password to SABnzbd's and the API key apps use."), and which claims the file by renaming it (a second use finds nothing), plans again against the settings file as the writer holds it and writes it with `fusenet_import::apply_to`, then removes the file. The page plans as `Origin::Web`: `scripts_dir` and a category's `script` are not imported (only `config.toml` sets them), a category's folder that would be written passes the checks of Settings, Categories (`category_dir.rs`, S-B15) or the category is not imported, and `work_dir` and `watch_dir` pass those of Settings, Downloads (`download_dirs.rs`): a new work folder while jobs wait, or a watched folder that is not a folder, is not imported. Those folders are looked at before the plan, away from the config writer's thread, so a mount that hangs holds that request and not every write of the config. Each is a line under Not imported with the reason; `fusenet import` takes them all. A file is removed too when cancelled or an hour old. A password or key the import changes ends every session, and this browser gets a new one. Needs the page's script.
- **Log** reads the end of `logs/fusenet.log` (`Logs::tail`), drops the setup token's line and passes the text through the log's redactor. The page holds the newest 500 lines, a level on each (a line with none has its parent's); the level and text filters run in the browser. **Refresh** swaps the lines in place; **Download log** is the text of `showlog`. A line's leading time is a `<time data-ts>`, which the page shows in the visitor's own zone, and the level and text filters live in the address (`level=`, `find=`), so a reload keeps them.
- **Orphans** lists what `Dispatcher::orphans` says no job owns, each with the name its NZB gives, its size on disk and when it was last written, and deletes one or all through `discard_orphans`, which refuses a folder a job owns.
- **The log of a job** holds one INFO line for each event, with `name` and `job` fields: `job added`, `job started`, `download:` and the steps after it, `job held`, `job released`, `job completed` (with the folder), `job failed` (with the reason), `job retried` and `job deleted`. None is written for an article.

```mermaid
flowchart LR
  get["GET /settings/…"] --> frame["Frame: tabs, notices (saved, restart pending, engine error, file changed)"] --> page["the page, from Settings and the Snapshot"]
  post["POST /settings/…"] --> gate["guarded_post"] --> values["Values (the form as text)"] --> check["check: what the form can know"] --> writer["ConfigWriter::run: stale? source? file.edit(apply)"]
  writer -->|"Settings::parse refuses"| field["the page again, 422, each message on its field"]
  writer -->|written, applied live| saved["303 to the page with ?saved=1, or HX-Redirect"]
```

- **A list first.** News servers and Categories show a row for each item and nothing else open. A server's row has its name, `host:port` with `TLS` or `no TLS`, `On` or `Off` with how the last probe went ("Cannot connect, 2 min ago: the problem"), connections, priority and the bytes it sent today, this week and in all (`stats::server_stats` over `server_day`, the sums System prints); a category's has where its files land (`complete_dir/<dir>`, or the full path), what is done after the download, its priority and its indexer categories with their names (`5000 TV, 5045 TV/UHD`). Every row has one action group on the right, in the order Sync now (Apps), Test (Servers, Apps), Edit, Turn off (Servers) (D14 of the second UX sprint): `.item-actions` and the Edit `<details>` are `display: contents`, so the summary is a cell of the row's first line and keeps its place when it opens (Edit and Close share one cell, the shut word hidden), and the form (`::details-content`) takes the row's whole width below. Each list sets its number of actions in `--acts`. A server row's Test posts the row's form (`form=`) and, with htmx, swaps the row with the result in it; Turn off and Turn on swap the row too, with the sentence as a notice. On a wide page Categories is a table: a header (Name, Folder, After downloading, Priority, Indexer categories) over rows that are the same list items, with each fact's own label hidden and Edit in the last column; under 47.5rem it is the stacked item again. The default category is always **Default**, and the others follow it by name. A level reads Download only, Repair, Repair and unpack or Repair, unpack, delete archives, a priority Force, High, Normal or Low on every form, and what a named category takes from the default is said as `Default (Repair)` and `Default (High)`. The row says what is saved, whatever a form that came back refused holds. Each row's form is a `<details class="item-edit-box">` behind an **Edit** toggle whose name carries the item's (`Edit tv`, as a screen reader says it), and the form to add is a `<details class="add-box">` above the list behind **Add server**, **Add category** or **Connect app** (its submit is **Add**). Native disclosures work with no script and under the CSP, and they are in the page, so a form that is posted with no script still finds its fields. A form is open when it is the one a submit came back to (a refusal, or a **Test server** answered with no script), and the add form is open when the page has nothing else to show (no server). The field that is wrong has `autofocus`, so the cursor is on it. A saved page goes to `#server-N` or `#category-N`, the item just added included, and the `:target` row is tinted.
- **A form is plain.** Every form posts with the token in its `csrf` field and works with no script; htmx only takes the answer of **Test server** in place (on the first-run page too, where **Test connection** posts the form and reads only the token and the news server's fields, and the answer is the result alone, a `200` with the wrong-token count and the throttle kept; with no script it is the page again, which says to type the token and the passwords again, because a page never prints one), and sends **Delete** and **Make a new key** after their `hx-confirm`. The first-run page shows the folders `config.toml` names (the snapshot's `Dirs`) and a save writes a folder only when it differs from what the file resolves to, so a file written by hand keeps its folders; a refused save names every mistake at once, and a relative folder is refused. An htmx answer that goes on is `200` with `HX-Redirect` and no `#part`: a page already at the same address with another part would only scroll.
- **No explaining text.** A page of Settings, Setup or System has no paragraph under a heading and no hint that restates its label: a hint stays where a field would be got wrong without it (a format such as `0775`, a unit, what empty does, a consequence that is not obvious). A heading that repeats the tab's name is `sr-only`.
- **A button says what it did.** A redirect carries `?saved=1` or `?done=deleted&name=Old+provider` (`Done`, a fixed list of words with only the name from the address), and the next page prints "Deleted Old provider." in `[data-done]`. `app.js` takes the words out of the address once they are shown and puts a refused form, which was posted to `/settings/servers/0/save`, back at the page's own address.
- **A row on a phone** is its name and state, its address beside its acts, and its facts in one line of soft words, at most 96 px with nothing wrong, and the list starts within 300 px of the top (D59, D60). What is only the default, or is counted on System too (`Fact::quiet`, `Fact::counted`), is not said there, nor that a server works. On a wide page a value taken from the default category says "Default", soft, with the value in its title (D41).
- **A link that names a row opens it** (D56). `/settings/servers#server-1`, `/settings/indexers#indexer-2` and `/settings/apps#app-0` go to the row, open its form and put the focus on what is wrong now, which the row says in `data-mend`: a server's Host, Password, User name or Connections, an indexer's key, address or used-up limit, or its Turn on, an app's address, key or category. With nothing wrong the focus is on the row's own Edit. An indexer's row that its first test draws again keeps the form, what was typed in it and the focus, and the focus goes to the field the test found wrong unless a person is typing. The row a button just changed stays shut.
- **Each edit is made on the config writer's thread** against the file as it is then, by `toml_edit`, so comments and order stay and a key the form does not know (`ca_file`, `pipeline_depth`, a category's `script`) is left alone. `Settings::parse` checks the result before it is written, and its message is shown on the field it is about: the key in the message (or after the comma of `[web], local_networks`) names the field, a message about another `[[server]]` is a general error. A default is written only where the file has the key already, so saving a form does not fill the file with defaults.
- **A category's folder** is a path below the finished folder (what the SABnzbd API may also write) or a full path such as `/media/books`, which only a signed-in session can set (`category_dir::CategoryDir`; a key cannot reach `/settings`, and `set_config` keeps `RelativeDir`, so a key still cannot make the server write anywhere). A full path is looked at on a blocking thread before it is written: it has no `.`, `..`, empty part, backslash or control character; it exists (the server makes no folder outside its own) and is a folder; it is not inside the work folder or the data directory (which holds `nzb/`, the database and the secrets), after links are followed, unless it is below the finished folder, which a relative folder reaches too; and a file can be made in it (a `.fusenet-probe-*` file, removed at once). Each refusal is one `Refusal` variant whose words are shown on the folder field, and nothing is written. A folder the form does not touch is kept as the file has it, without looking at the disk, so a mount that is down does not stop an edit of the category's level. Each category's row says where its files land, the full path (`complete_dir/<dir>` for a relative one). Docker needs the folder mounted into the container.
- **A server and a category are told apart by their place in the file and the name they had when the page was made** (`was`). A page that is out of date gets `409` and nothing is applied to another table. A category's name is shown and not edited, because an app asks for it by that name and a job keeps the name it was added under.
- **The level of a job with no category is set on the default category.** The engine reads the job's category's `pp`, then `*`'s, then `[downloads] default_pp` (`add::choice::choose`), so the default category's form has no empty choice and shows the level that applies, choosing it writes no `pp`, and Downloads has no second field for it. The file's own `default_pp` stays as the file has it.
- **Downloads writes only what changed.** A save compares each value with what the file has as the file reads it (a rate, a size and the permission bits parsed, a folder as text) and writes the keys that differ, so `50MiB/s` is the `50MiB/s` that was there (a size is shown in GiB, MiB or KiB when they divide it exactly, else GB, MB or KB), a form nobody touched leaves `config.toml` byte for byte as the user wrote it, and a file with no `[downloads]` gains none. `check` parses the rate, the size and the permissions and answers every field that is wrong at once, in words with the backticks of the file's own messages taken off (`Errors::in_words`). A new watched folder has to be a folder that is there (the same words as a category's folder); one the file already names is left alone, so an import that names a folder that is gone does not hold up a save. History keeps is one row, a choice and a number that the page's script turns off for **Every job**.
- **Secrets.** A password field holds the mask or nothing. The answer that refuses a form is the one exception: it holds what the same request sent, a typed password or key too, so a typo in the address does not cost the key (D57). It is `no-store`, and no other page and no log has the value; the login form, whose one value is the wrong one, comes back empty. A server password that comes from an environment variable or a file is not the form's: its field is disabled with where it lives, and a request that tries to set or clear it is refused with `fusenet_config`'s words (`` `password` comes from the environment variable X; change it there``). A save that moves such a server to another host, port or TLS is refused too, since the mask stands for a secret only at the address it was stored for, with where the password comes from and that the address is changed in the config file; the same for an indexer's or an app's key and its URL. The same for the keys and the password hash, which `store_secrets` routes. Each key has a **Copy** button (the clipboard API, and where the page is not a secure context, the text selected and copied the old way); a new key and **Log out everywhere** ask in the page's dialog, and a placeholder on these pages is always empty: an example goes in the hint, with what empty means. A UI session sees `api_key`, `nzb_key` and `feed_key` on Security only; `prowlarr_api_key` is not printed.
- **A new password or key ends every session, and the visitor who made it gets a new one** in the same answer, so changing the password does not send you to the login: every other browser has to log in again. A wrong current password counts against the same limit as a wrong login.
- **An outside edit.** `ConfigWriter::changed_on_disk` is asked on every Settings and System page; a changed file shows one note with **Reload config**, which posts `/settings/reload/<page>` or `/system/reload` and goes back with "Read config.toml again." A save that finds the file changed is refused with one message and one button, **Reload the file and save my change**: it posts the same form with `reload_first=1`, and `settings::run` reads the file again before it runs the action, so what was typed is saved on top of the outside edit (a changed item is the usual stale 409). The page-top note gives way to the form's while a refusal is shown (`:has(.form-changed)`).
- **A restart has a cause.** `Live::restart_causes` holds one sentence for each thing the file says that the process has not taken up ("The folder for downloads in progress changes to /x after a restart.", "The downloader refused the servers in the settings: …"). A save that added a cause (`Live::restart_added_since`, which compares the apply that added the newest cause with the request's own snapshot) says "Saved. It takes effect when fusenet restarts." (`saved=restart`), any other save "Saved.", and the page names the causes, System lists them, and each has **Restart now** (`POST /system/restart`, in `data-confirm` that says a fusenet started by hand stays down). It asks `StopRequest::ask(Stopped::Restart)` (exit 75, which `restart: on-failure` and systemd restart on) and answers a page that polls `/ping`, waits for fusenet to go down and come back, and then goes to System; after 90 s it says that nothing started fusenet again. `work_dir` is refused while a waiting, held or running job has its files in the folder the engine works in; a failed job awaiting a retry is not counted (HP15 says "retryable"; counting it would read all of history).
- **One probe tests a news server** (`server_status::probe`, over `fusenet::check_server`) for Setup's **Test connection** and the Servers page's: green "Connected and logged in (63 ms).", or "Connected (63 ms)." when there is no login to give and the server wants none, or red with the phrase of `plain.rs` for its kind, what to try, and the library's own text in a muted `<small>`. A server that wants a login the form does not give fails on its User name: with a script the answer is that field's note (`field_note.html`, as for any field of the first-run page), which `app.js` puts under the field until the next Test. A password left as the mask is the stored one at the host, port and TLS it was stored for (`masked`); at another address nothing is connected to and the Test asks for the password again, as `config&name=test_server` answers SABnzbd's "Password masked in ******, please re-enter". It uses the platform's roots, not a `ca_file`. `ServerStatus` keeps the last outcome of each enabled server by name, under a digest of the login it was made with (host, port, TLS, user and password), and drops an outcome made with a login the server no longer has: it is probed when the server starts and each time the settings are applied and its address, login or state differ from the last probe (`ConfigWriter::changed_signal`), and a Test of a server as it is stored records too. The Servers row says "Working, checked 2 min ago" or "Cannot log in: Wrong user name or password. 5 min ago", System lists it, and `mode=fullstatus` fills `servererror`. The engine's own events (`ServerUnavailable`, `ServerPenalised`) mark a server failing and an article it delivers clears that, but not a refused login, since a session that logged in before the refusal still delivers (`follow.rs`); a failing server is probed again every two minutes (`ServerStatus::recheck`), so a failure ends once the server answers, with nothing downloading too. It is the one place a refused login is kept, whoever met it (a probe, a Test, a probe of a held queue, a job's events), since some providers lock an account after repeated bad logins: `Live` gives it the enabled servers on each apply (`ServerStatus::follow`), and a job is submitted to all of them but those whose login, as it is now, was refused (`ServerStatus::usable`, read once at the submit, which holds the job when that is none, and given to `Engine::submit_to`), so neither a job nor a probe of a held queue nor the timer logs in to them. A save that changes the server's login, or a Test of it that logs in, ends the refusal. Two limits stay: a refusal is kept in memory only, so after a restart the start's probe, a held queue's due probe and the relaunched download each log in to the server once more, and a save that changes a refused server's login costs a login from the status probe, one from the held queue's probe, and one from each connection of a job it resubmits. When every enabled server fails, the Queue says so in the words System uses for a login it refused ("news cannot log in. Wrong user name or password.") or "No news server answers." with the problem, and Edit server.
- **Failed downloads** stay visible until retried, archived, removed, dismissed or replaced. Reading History does not acknowledge a failure. A dismissal identifies the job and its finish time and keeps the History record. Migration 034 also resolves failures linked to a later library placement, including a pack once every episode has been replaced. **Search similar** uses the release title or job name and opens the ordinary search results.
- **Needs attention** is `ui::attention::notices`: no server on, the engine's refusal, servers that fail, the restart causes, indexers whose chip is red (held, key refused, test failed), apps that cannot sync (`AppSync::trouble`), unresolved failed downloads outside the archive (five on Home, twenty per page on System), the disk pause, forwarded headers and a changed file. Every page of the signed-in site counts them on the rail's System entry (`ui::attended`, `NavEntry.badge`). System reads one `Snapshot`, the store and the disks the way `fullstatus` does (`http::measure::status`). Its per-server table is `stats::server_stats` over `server_day`, in UTC days ("224 of 256 asked (87%)" for the articles found today, rounded down), and is cards on a phone; each list has its count beside its heading, and an empty one has nothing else; every time is a `<time data-ts>` in the visitor's own zone; a path breaks after a slash (`fmt::path_breaks`). The proxy warning is `AppState::note_forwarded`, set by a UI request that carries `X-Forwarded-*` from a peer that is not a trusted proxy, and shown for an hour. **Clear warnings** is `Store::clear_warnings`.

The Settings and System pages print every value through askama; no `|safe`.

### Adding a page

1. A template that `{% extends "app.html" %}` with a `chrome: &Chrome` field on its struct. Put it in `templates/`, and its struct beside the page's module in `http/ui/<page>/`.
2. In `ui/pages.rs`: a `Page` variant and the arm of `of` that sends the path to it. In `ui/mod.rs::page`: the arm that renders it. The page takes `&Visit` and a `Chrome`, not the `Ctx`: a page that waits cannot hold the request.
3. Buttons: each posts under the page's path (the router already sends every `POST` under `/history/*`, `/search/*`, `/settings/*` and `/system/*` to `ui::handle`). Add a variant to `ui::Button`, the arm of `ui::button` that parses your paths into it, and the arm of `ui::post` that runs it, as `queue::Action` and `queue::run` are. `guarded_post` has done the origin and token checks by then, and gives you the form's fields.
4. A button that should change one part of the page answers with that part (`hx-target`, `hx-swap="outerHTML"`), and a part a stream replaces carries an `id` and `hx-swap-oob="true"` when sent that way. A list of more than a few dozen rows uses `data-post` and one shared menu, as the Queue does.
5. The tests: the pages' headers and navigation are in `tests/serve_ui.rs` (add the page to `PAGES`), and what a real browser makes of it goes in `tests/serve_ui_browser.rs` (a page that loads with a CSP violation or a script error fails there).

### What a page must not do

- **Escape everything.** Every value in a template is printed by askama and so escaped. Never `|safe` a value from outside (a release title, a job or file name, a log line, an indexer's error, an `addurl` link). A new fragment that is assembled by hand, as markup in a `format!`, takes only numbers and askama output.
- **Links** to an address from outside are rendered only when it starts with `http://` or `https://`, never `javascript:`.
- **No inline anything.** No `<script>` with a body, no `<style>`, no `style="..."`, no `onclick=`: the CSP blocks them, and `tests/serve_ui.rs` fails a page that has one. A bar is a `<progress>`, a colour is a class in `app.css`.
- **No `hx-on`, no `js:` expression**, which need `eval`. `hx-confirm` is fine.
- **A link or an action URL** is `{{ chrome.base }}/...` (or `base` in a fragment), so that it works under `url_base` and behind a proxy that strips it.
- **A fragment the stream sends** is rendered per client (its base), from the shared state; do not cache markup with a base in it.

### The kit: what a page applies

The frame (`templates/app.html`, the first part of `static/app.js`, the top and the notice block of `static/app.css`) does these six things for every page. A page uses them with an attribute or a call; it writes no script of its own.

| To | Do this | What happens |
| --- | --- | --- |
| Ask before a button deletes | `hx-confirm="Delete Alpha?"` on an htmx button or form. On a plain form, a `data-post` row button or a row-menu item: `data-confirm="Delete Alpha?"` on the form or on the button | One `<dialog id="confirm">` opens with that question. Its yes button is red and carries the button's own label as its verb ("Delete", "Log out everywhere", a trailing `…` dropped), or `data-confirm-yes="Delete"`. Cancel, Escape and a click outside answer no, and nothing is sent. The question names the item and what goes with it. No `window.confirm` is left, and `drive.mjs` fails a test whose page opens one |
| Do something to a whole list | `data-post` and `data-confirm` on a button that is in no row | It asks, posts and swaps nothing: the stream brings what changed. It posts what it was when it asked, though the list was replaced meanwhile. `data-confirm-safe` makes the dialog's yes teal, for an act that destroys nothing |
| Copy a value | `data-copy` on a button beside a `<code>` in one `dd` | The text of the `<code>` is on the clipboard, also at an http address, where the browser has no clipboard API |
| Say something after an answer | An htmx handler: `ui::notice::with_notice(response, Kind::Ok, "Deleted Alpha.")`. An answer that failed: a 4xx or 5xx whose body is one sentence | `HX-Trigger: {"notice":{"kind":"ok","text":...}}` (ASCII only, escapes for the rest) becomes a `notice` event, and the script shows it in `#notice`. `ok` is teal and hides after 5 s. An error is red and stays until its close button is pressed. In the script: `say(text, 'ok' or 'error')` |
| Show that a request is at work | `data-busy="Saving…"` on the button | While the request runs (an htmx request, or a form that posts for real) the button is disabled and reads that, and the form gets `aria-busy`. It is undone when the answer comes and when the page returns from the back button. Give it to any button whose request can take more than half a second |
| Name a category, a path or a job | `ui::fmt::category_label(name)`: `*` and the empty name read "Default", any other name as it is. `ui::fmt::path_breaks(path)`: a value to print as it is, which escapes the text and allows a line break after each `/` and nowhere else. `ui::fmt::name_breaks(name)`: the same for a job's or a release's name, after each `.`, `_` and `-`; a `title`, an `aria-label` or a question keeps the plain name. `ui::fmt::grab_title(link)`: the name of a job that has no NZB yet, from its link with the keys blanked | One word for the default category on every page. "Automatic", which lets the server choose a category from the NZB or the release, is another thing and is written by the form that offers it. A long name wraps between its parts on a phone, not between two letters |

What a page is drawn with is in `static/app.css`, above the sections of the pages. The spaces are `--space-1` to `--space-6`, the type `--text-small`, `--text-body`, `--text-head`, `--text-title` and the Queue's `--text-speed`, and a box or a button is `--control` tall (`--row-control` in a row; both are 2.75rem on a phone).

A page is drawn in the font of the device, and a phone's row keeps its lines in any of them, and with the browser's text a fifth larger. A line of a row never wraps: its end gives way, with the whole line in its `title` (written by `app.js`), so the fact that matters least is the last. What gives way first is the priority and then the category in the Queue, whose size goes whole or not at all; the category in History, and the time when the reason of a failure takes two lines (both are in the Details); the grabs and then the size in Search; the quality and then the date in Series. The word for a state and why a job failed or waits are the last to go.

| For | Use | Notes |
| --- | --- | --- |
| The head of a page | `.page-head` around the `h1` and what stands at its right | The page's one filled button (`.btn--primary`), or a `.facts-line` |
| The line over a list | `.list-head` with `.count`, then `.list-tools` (each filter a `.field`, a box to tick a `label.check`), then `.list-acts` | It draws the one rule over the list; a table after it has the rule under its own header row. A bulk delete is the last act and is a plain `.btn--quiet`: its confirm is red |
| A row's name, facts and acts | `.row-name`, `.row-facts`, `.row-actions` | In Settings: `.item` with `.item-id`, `.item-facts` or `.item-says`, and `.item-actions` in D14's order, which holds on every width |
| The words a phone has no room for | `.wide` around them | A phone leaves them to a screen reader. `.field--find` around a box to find in shows a lens there, where its label would be |
| A button | `.btn--quiet` on a row and beside the page's act, `.btn--act` when every row has the same act (Grab, Add) | `.btn--act` fills under the pointer and the focus |
| Facts with names | `.facts` for a column, `.facts-line` for a line, both `dl > div > dt + dd` | |
| A state | `.chip` with `--run`, `--post`, `--wait`, `--hold` or `--bad` | With none of them it is quiet, which is what fine and finished is |

Beside those, the frame also does these without being asked. On a phone it gives a button, a summary, a table link and a tab a 44 px target and a checkbox 20 px, and the Settings and System tabs wrap to a second line. A Settings form that was typed in asks before the page is left (`beforeunload`), unless it is being sent. It adds `#offline`, a banner under the page ("Lost contact with fusenet. Retrying…") with the live readouts shown as "–" and dimmed, from the moment the stream cannot reach the server until it can, and says "Back online." in an ok notice. It turns every `<time data-ts>` into the visitor's local time, and a time under a day old into "12 min ago" with the full time in its `title`. It gives every page a skip link and `<main id="content">`, Escape for every menu that opens with a click (the focus goes back to what opened it), the 100rem page width (prose is 70ch, a Settings form 60rem), and the colours with the contrast `src/http/ui/contrast.rs` checks: `--edge` for the border of a control, `--rule` only for the hairlines between rows, and `.btn--danger` red at rest. A control's border on a new page is therefore `var(--edge)`, never a new colour.

### Tests of the UI

| File | What it proves |
| --- | --- |
| `tests/serve_ui.rs` | The assets (hashed names, immutable, ETag, 304, gzip when it is taken and never for a page, 404 for any other name, no session or `Host` needed), the same headers and no inline script or style on every page, the navigation and its current entry, `htmx-config`, `url_base` |
| `tests/serve_ui_session.rs` | The token (field and header, another visitor's, a stale one, across a restart), the same origin, **Log out everywhere**, the expiry at 30 days idle and 90 days old and the row's removal, the cookie's `Secure`, and all of it under a foreign `Host`, `local_bypass` and a trusted proxy |
| `tests/serve_ui_upload.rs` | Add NZB through the binary: the markup (the button first, the options, the link behind its disclosure, the category select, the token and the cap the script reads), a priority, a password and a name, the refusals in plain words that name the file, one file and several (one `.nzb.gz`) added as the API adds them, the category (`tv`, another case, none, one the settings lack), a file that is no NZB, an empty one, a broken gzip and one over 100 MiB unzipped refused with their reasons, the 100 MiB cap (one byte over refused, 100 MiB read to the end), a duplicate of a completed job, a request with no name, hostile and path-like names, the session, token and origin checks, and that the API key opens nothing here |
| `tests/serve_ui_series.rs` | The Series pages against a real fake TVmaze: an add on a fresh server (Add on the page, the search with nothing set first, the category made with no Newznab category), the category tab (one select of the categories, the file written, a name that is no category refused and nothing written), the search and its rows (the TVmaze credit, the choices, the Add form of each row), an add by htmx and by a plain form, `Already`, a refused value and TVmaze's failures, a show with each state (a file, a live grab that links to the queue or to history and asks again every two seconds, then stops), a row that is gone, each monitor toggle and the fragment it answers with, a search as a row of the queue and the notice that names it, a part the show does not have, the removal that leaves the files, hostile names as text, the token, origin and session of every button, the headers, and the `url_base`. Each page is held to the rule that it says nothing a label or a datum does not |
| `tests/serve_ui_history.rs` | The page against `mode=history` for the same jobs and filters (order, status, category, storage, failure message), paging and clamping, the page sizes and the pager above and below, the archive as a tab and a job given back, a row's panel (stage log with the server's name, the folder, a headline for a failure), Retry's line and its password, the three bulk acts (what the filters show, only the jobs they counted, refused when one of them changed, the archive left, a job that needs a password left out of Retry), Find's words against the API's `search`, how a retried job ended, hostile names and filters as text, each button against the same change through the API (archive, delete with and without files, retry, a 404 for a path that is no action), the CSRF, origin and session checks of the four buttons, and the `history` event: the counter in the page's stream address, at once for a stale page, on a finish and on an archive, none for a Queue stream |
| `tests/serve_ui_queue.rs` | The page against the SABnzbd API for the same jobs, each button (one Delete that takes the work folder, the row edits, the speed menu and the human value in `config.toml`, a bulk action and Move up and down, a Grabbing row's words, the names of the buttons, the first steps of an empty instance), what the stream sends and when (the snapshot, a replaced row, an appended row, a deleted row, a placement, nothing when nothing changed, at most one frame a second, the numbers of a running job), hostile names in every fragment, and the end of a stream with its session |
| `tests/serve_ui_settings.rs` | Each Settings form through the binary: every form of every page has the visitor's token and every post is refused without it, from another site and signed out; a server added, edited, turned off, tested (with the stored password for the mask) and deleted with the file's comments kept and the engine started with no restart; the file's refusals on their fields with nothing written; a password never printed and one from the environment refused; a category and the default; a category's full path (set by a session and by no key, each refusal on its field, kept while the form leaves it, a job published there on the same and another filesystem and found by Sonarr's import rule, `del_files` while a category has the path, the API still refusing one); the Downloads form round-tripped and each empty field taking its key out; `work_dir` refused while a job waits and waiting for a restart; the keys and the password changed while this browser stays in and the others end; Who can get in; hostile names; a file changed outside, found, refused and reloaded; the Servers and Categories lists (a row of each item's facts with its form shut, the add form shut while there is a list and open when there is none, a refused form open with what was typed and the cursor on the field at fault and the others shut, a saved one shut with the page at the item just added, a **Test server** without a script coming back open, the bytes a server sent agreeing with System, hostile names in the rows and the toggles) |
| `tests/serve_ui_system.rs` | The System page: its facts and disks, what each server sent against the news server's own count, a server turned off, what needs attention (no server, restart pending, the proxy warning and a trusted proxy that raises none, a file changed outside), the warnings newest first and cleared, a warning with a hostile file name |
| `tests/serve_ui_settings_browser.rs` | Headless Chrome on the Settings and System pages: no CSP violation or script error in light and dark, nothing wider than a phone, Categories as a table under its header at 1280 px and stacked on a phone, the Downloads folders as wide as the page and the History number off for every job, Copy putting each key on the clipboard, the dialog before a new key and before Log out everywhere (No keeps the key and the session), photographs of Downloads, Categories and Security into `target/verify-evidence/ux-l4b-c/`, hostile server and category names as text in headings, fields, confirmations and the answer of a refused form, and the buttons: Test server in place, Save, Turn off, Delete and a new key after their confirmation with htmx's redirect, a new password, Log out everywhere; in a browser, the forms of Servers, Categories and Indexers hidden until a toggle (checked by `checkVisibility`), Edit opening one item and the button one add form, a refusal open with the focus on the field, a saved form shut, the first run open, the lists and every form open within a phone's width with toggles a finger can hit, and the indexer add that puts the focus back on its button |
| `tests/serve_ui_frame_browser.rs` | The frame in headless Chrome: the confirmation dialog for an `hx-confirm`, a `data-confirm` row item and a `data-confirm` form (No keeps everything, Yes acts, the yes button is red and says the verb), an error notice that stays until closed and an ok notice that goes by itself, a busy button with a slow indexer and a busy plain form, the offline banner when the server stops and "Back online." after it restarts, the 100rem page at 2000 px and the colours of the controls in light and dark, and a time as "12 min ago". It photographs each into `target/verify-evidence/ux-l1/` |
| `tests/serve_ui_kit_browser.rs` | The kit in headless Chrome at a desktop's size and a phone's: one header line and one rule over each list, no two rules with nothing between them on any page, one height for the boxes of a row, one order and a shape for a row's acts, one filled button a page, the red edge of a failed job alone, and readouts that name their own values |
| `tests/serve_ui_history_browser.rs` | History in headless Chrome, at a desktop's size and a phone's: rows that keep their height on the screen while jobs finish, with a menu and a Details open, and new rows at the very top; a change told during a fetch; a bulk question left open while jobs finish; the end of a retry said though the filter hides it; the password dialog; Copy with no clipboard API; the first row and the height of the rows on a phone |
| `tests/serve_ui_home.rs`, `tests/serve_ui_home_browser.rs` | Each part of Home empty and full, its poller and its stream, a job that ends in its row with nothing under it moving, the times in words, the addresses from before Home, More, and the six places on a phone of 360 pixels. It photographs the pages into `target/verify-evidence/home/` |
| `tests/serve_calendar.rs` | The feed: what is in it, a moved date, a poll, the key against every other door and in no log, a new key |
| `tests/serve_ui_queue_browser.rs` | The Queue in headless Chrome: a paused job that keeps its place until it is resumed or a job is moved, a selection that moves no row, Find's words, and on a phone the first row, the height of the rows and the menus within the screen |
| `tests/serve_ui_browser.rs` | Headless Chrome, driven by `tests/browser/drive.mjs` over the DevTools protocol (Node 22, no packages): no CSP violation or script error on any page in light and dark, the first-run page's Test keeping everything typed and then Save and start reaching the engine, the login form and Log out everywhere, hostile names from an NZB and an indexer as text in the DOM after every kind of update, the buttons with htmx's token, files picked and dropped on the Queue page (each answer as text, hostile file names, the rows arriving by the stream, the drop state, a file over the cap the page was given), live progress, the History page (hostile names and upload file names as text, a job that finishes arrives with no reload, a filter changes the list and the address in place, the buttons, and a script's output as text behind its summary), the page after a server restart and after its session ended, the page on a phone |
| `tests/serve_ui_load.rs` (`--ignored`) | HP18 on 300 rows with a real engine downloading one job: the frame test at 4x CPU throttle, and the CPU of an idle server with one stream, of 50 streams on an idle queue of 300 jobs (the server's whole CPU asserted against the 0.2 % budget in a release build) and of 50 streams while a job downloads (reported). [The numbers](#the-numbers-of-the-ui) |
| unit tests in `src/http/ui/` | `build` and `diff` over any state, every piece of markup (hostile text, no whitespace between rows, no inline style), the button paths, the token, the formatting, the asset names and the vendored checksums |

The browser tests skip, with a message, on a machine with no Chrome and no Node 22. `FUSENET_REQUIRE_BROWSER=1` turns that into a failure: CI sets it, and so does `scripts/ci-local/run.sh`. `FUSENET_CHROME` and `FUSENET_NODE` name the programs.

### The Search and Indexers pages

```mermaid
flowchart LR
  q["GET /search?q=&type=&cat="] --> form["form::read: checked, or a sentence"]
  form --> find["Indexers::search: the aggregate's rules, each failure by indexer"]
  find --> rows["rows: the best copy's size, age, category, lands in; a badge and a table of copies when there are several"]
  marks["Store::release_marks: a job has any copy?"] --> rows
  hub["Hub: that job's state"] --> rows
  rows -->|"Grab: POST /search/grab/N?others=15,19"| grab["release::grab_first, origin ui: the best copy, else the next"]
  grab --> cell["state cell: asks again every 2 s until the job is done, and says which source it came from"]
  ix["POST /settings/indexers/..."] --> change["indexer_edit::Change"] --> writer["ConfigWriter: file replaced, settings live"]
```

| Where | Owns |
| --- | --- |
| `http/ui/search/form.rs` | The query string of the page as a checked `Asked` or a sentence (text, category, season and episode of a TV search, indexer, `sort` and `order`, offset); the category is the type of the search (a Newznab number: TV 5000 is `tvsearch`, Movies 2000 `movie`, Music 3000 `music`, any other `search`), an old link's `type` and a settings category's name still parse, `S01E03` and `S01` in the text are read into season and episode when those fields are empty (`Asked::read` says so), and a Season or Episode with a category that is not TV is dropped; the `Request` every indexer is sent a form of; the link to another page, and to the same search in another order |
| `http/ui/search/order.rs` | The table's order: `Column`, `Dir`, `Order::read` of the address, what a click on a header asks for, the sort itself (a missing value last, a tie to the newer), and `WINDOW`, how many releases a sort covers |
| `http/ui/search/mod.rs`, `view.rs` | The page, `POST /search/grab/N` and `GET /search/state/N`, and the rows' markup |
| `http/ui/search/sources.rs` | The copies a row stands for as its links name them: `others=15,19` (at most 15, each a release number, none twice) and `only=15` (a copy the grab is for, one of the row's) |
| `Indexers::search` (`indexers/aggregate/find.rs`) | `find`, and which indexer failed with what, for the notes |
| `store/marks.rs` | `Store::release_marks`: for each release of a page, the job that has it |
| `indexer_edit.rs` | `Change` (add, update, switch, delete an `[[indexer]]`) and `apply` to the document; `Fields::from_form`, the one place a form's text becomes a value |
| `http/ui/indexers/` | Settings, Indexers (`Which::Indexers`, at `/settings/indexers`, with the Settings frame): the page, its row and its list, and the buttons under `/settings/indexers/` |

Decisions the plan left open:

- **A search is a GET.** The address holds the query, so it can be bookmarked and the back button works. The GET is answered at once: its results region (`#search-results`) says `Searching 3 indexers…` and asks for the same address with `hx-get`, `hx-trigger="load"` and `hx-select`, and only that request (`HX-Request`) runs the search, so a slow indexer never holds the whole page. There is no stream per indexer: the region comes when every indexer has answered (the aggregate's bounds, each indexer's timeout). The form is one row (the box, Category, Indexer, Search); Season and Episode appear beside them only while the selected category is a TV one (CSS `:has` on `option[data-tv]:checked`, and the script leaves a hidden one out of the request). On a phone the box and the button stay and the rest sit behind a **Filters** disclosure whose summary says what is set. A search that waits says `Searching 5 indexers…` and its button is busy. The address's state keeps how far down the results were read (`history.state.top`), and Back or a reload goes there once the results are in, unless the person has moved the page by then. A page is 50 releases, with `Previous 50` and `Next 50` above and below the table. **Find** above the table is a GET of the same search with `find=`: like a sort it reads the newest 300 releases, keeps those whose titles have every word in any case, then sorts and pages them, so the count and the pages are of what it found, and every pager and sort link keeps it (`Found among the newest 300 releases.` when the window was cut). Release titles print through `fmt::name_breaks`, which breaks a scene name after each dot, underscore and dash, so a long one does not widen the table. The notes of indexers that could not be searched are a `<details>` whose summary is the count; it is open on a wide screen and shut on a phone. A row none of whose sources may grab (each one's grab limit is used up) has no Grab and says `Fake 1: grab limit reached`.
- **The results are a table, and its headers sort it.** One row for each release, as wide as the page's content (the page is 100 rem wide, as every page is): title with its Details link and, for a release with several sources, the badge and disclosure under it; indexer; age; size; grabs; category; where a grab lands; and the state cell. Title, Indexer, Age, Size, Grabs and Category are links. A click sorts by the column, a second click reverses it, and `sort=grabs&order=desc` is in the address, so a reload, a link, Previous and Next and the next search (the form carries the sort in two hidden fields) keep it. A first click goes the way the column's values are most wanted: words from the first letter, the youngest, the biggest and the most grabbed first. For Age `asc` is the age that ascends, the youngest (newest) first, which is the default and has nothing in the address (`sort=age&order=asc` is the same page). `sort` that is no column, or `order` that is not `asc` or `desc`, is a sentence in the page's way (nothing is searched); an empty value is the default. A phone (under 47.5 rem) has no table: a release is its name over the whole width, then its facts in soft words (`.release-facts`, in the title's cell) beside its acts, at most 96 px for a name of one line, and the first starts within 360 px of the top (D59, D60); the headers become a "Sort by" row of the same links. On a wide page the state and its button stand in one line, so every row has one height, and the Goes in column names the category of the job that has the release.
- **What a sort covers: the newest 300 releases of the search.** The aggregate reads indexers only as far as a page asks, in date order, so a sort by grabs or size cannot be exact over a search whose releases were never all read, and one over "whatever has been read" would reorder as pages were visited. Prowlarr sorts in the client what its one fetch returned (100 for each indexer, no paging); NZBHydra2 sorts what it has loaded, one chunk and then Load more or Load all. fusenet fixes the window: the default order is read as it was, a page at a time, and any other order asks `Indexers::search_newest(WINDOW = 300)` for the newest 300 releases of the search, sorts them and pages through the sorted list. The horizon makes what was served final, so those 300 are the same releases whatever else was read before or after (but for releases that share a second at the 300th place, whose order two searches can differ in), and every page of one sort is a page of one list. A search that lists 300 or fewer (`Found::complete` and a total that fits) is sorted whole and the page says nothing more. Otherwise a note says `Sorted among the newest 300 releases.`, and the count (`1 to 50 of 300 releases`) is the window's, where the default order's total is as far as the indexers have been read. Reading 300 costs three pages of one indexer (a search of several indexers whose dates do not interleave can take more, within the 30 pages and 3,000 releases of a search), and the merged list is cached with the others, so the next sort or page asks no one while it lasts (10 minutes, and only when no indexer failed). A sort never reaches the feed, `GET /api/v1/search` or any other caller: it is the page's own.
- **Grabs is the sum of the sources.** An indexer counts its own downloads of a post, so the row shows the sum over the copies it lists (at most 16) and the page says so under the table when a row has several sources; the disclosure keeps each source's own number. The sort uses the same sum. A release no source gives a number for shows nothing and sorts last.
- **Sorted rows are not regrouped.** The default order puts the posts of one title together inside a page (below). A sort is the order the person asked for, so it does not: the same title is next to itself only when the sort puts it there.
- **The type is also a filter.** An id-less movie search and a music search with no artist go to an indexer as a plain `t=search` (the indexer client's rule), so with no category picked a TV, movie or music search carries the standard 5000, 2000 or 3000. A category picked sends its `newznab` list instead (HP13).
- **A release is marked** when a job has it by its `release_id`, by the NZB served for it (`release.content`), or by its name in any case, as an app that fetched the NZB through a link and uploaded it names its job. The job that stands for a release is the one not finished, else the one that completed, else the newest that failed.
- **The state cell follows the job by polling**, every 2 s, until the job is done: Queued, Downloading with a percent and the server's own steps come from the live queue, Completed and Failed from the row. A failed job's row offers Grab again.
- **A grab's category** is the one the release's number picks (the **Goes in** column says it), or the one chosen in the row's **▾ Grab into** menu (a `details.menu` of every category, `*` as Default; `POST /search/grab/N?category=movies`, or a `category` field). A name the settings do not have is 400 and no job. The answer is the row's state cell with `in movies` in its chip and an out-of-band swap of the Goes in cell, so the row says where the job went. A release that was pruned, or never listed, is 404 "search again"; one that cannot be had is 409 with the indexer's own words to a plain post, and to htmx a 200 with the row's cell: `Not grabbed: Fake 3 has removed this release.` and a line for each source when several were tried (worded from each `Failure::why`), with a Grab again.
- **A release with several sources is one row** (`aggregate::Post`): the best copy's title, size, age, indexer and category, a badge that counts the indexers (`3 sources`, naming them in the order a grab tries them), and under it a `<details>` with a table of every copy (its indexer, age, size and grabs, and a Grab of its own). The row's marks look at every copy; the copies' Grab is offered while the row's is, and the stylesheet hides it the moment a swap takes the row's away (`:has`), without a script. A page lists at most 16 copies of a release. **Posts that share a title are put together** inside a page: a repack or a post of another size is a row of its own, and it follows the row it repeats, which stays where its date puts it (the feed keeps the order of dates).
- **A grab tries the copies in order.** The row's Grab posts to `/search/grab/N?others=15,19`, where `N` is the best copy's row and the others follow in the order of preference, because a request cannot ask the search again. The server looks each row up (a number that is no row is left out; the first has to exist, else 404) and `release::grab_first` takes the first whose NZB can be had: a takedown (404, 410, error 300), a page that is no NZB, a limit, a backoff, a refused key, a disabled indexer. Each try is the indexer client's own, so a copy that is held is skipped without a request, and a try that reaches an indexer counts against its `grab_limit`, takedowns included. An NZB that fusenet cannot keep (status 500) ends the grab, because the next copy would meet the same, and so does a job the add path refuses (a duplicate). The job is linked to the copy that was used (`release_id`), and history names that indexer. When every copy is refused the answer is 409 and, for more than one copy, a line for each source and its reason: `None of its 3 sources could be had.`, then `Fake 2: No such item`, and so on.
- **A release whose job is not finished is grabbed once.** A row whose job is not finished has no Grab, but a second tab or a page from before the job can still post one. It adds no job and answers with the row of that job: `release::grab_first` looks for one before it asks an indexer, and `Store::add_grabbed` looks again in the commit that would add the job (`JobRelease::once_of`, every copy the link names), so two grabs at once make one job. An app's grab (`/api/v1/search`) adds a job each time, as Prowlarr's does, and `no_dupes` decides what it is.
- **A release of what is watched is grabbed for it.** `Movies::whose` and `Series::whose` say which watched movie or show each release of a page is of, by the rules the watchers choose by but for what is wanted: the resolution, the monitor flags and the files do not matter to a person who picks a release. **Goes in** is then the library's category, a link to the movie or the show, and the row's links name it (`for=movie-3`, `for=show-7`). The grab is recorded for it as a watcher's is (`LibraryPick`), with the origin `ui`, so the import files it. The file an episode or a movie has gives way, as after Replace, when fusenet placed it; one it only found is a person's, and stays with the new one beside it. A season pack is grabbed for the episodes that are out and have no file, or for all that are out when none lacks one. Nothing is grabbed for a library whose folder is not there. A release that could be of two, a cam or an episode TVmaze does not list goes where its category says, and so does a grab into another category. A cam says `Cam` on its row.
- **A copy can be grabbed alone.** Its button posts `?others=15,19&only=15`: that copy is the only one tried, and if it is refused no other is. A link that names its copies wrongly (not release numbers, more than 15, an `only` that is not among them) is 400 before any indexer is asked.
- **The state cell follows a job of any copy and names the source.** `GET /search/state/N?others=15,19` marks the row with the job that stands for any of its copies (not finished, else completed, else failed; of those that stand alike, the one grabbed from a copy, else the first copy), and a row with several sources says `from Fake 3` beside the chip, from the copy the job was grabbed from (`ReleaseMark::linked`).
- **The comments link** is shown as Page only when it is an http or https address with no key in it (`scrub::prepare` has already dropped one that had); an item's NZB link is never on the page.
- **The forms that add an indexer are behind one button, in a toolbar over the list** with **Test all** (every indexer that is on, at once, answering the list with each result and a notice that counts them). `#indexer-new` is a `<details class="add-box">` around both forms (from the list, by its address), open only when the list is empty. Each form has a priority, limits, **Test connection** and a result region. **An add tests first**: `Indexers::probe` asks for the caps of what the form holds, then for one release with the key (`t=search&limit=1`, since caps need no key), and keeps nothing; when it fails the form stays as it was with the reason and **Add anyway** (the answer is retargeted to the form's `#add-…-result`); when it answers, the indexer is written, tested once more so its row is Working, and the list answers with `Added.` in the new row. A name already in use and an address and key already in use are refused (`indexer_edit::clash`, not the config crate, so old files still load). Each row counts the searches and grabs it was asked as a label with its window (`Searches, last 24 h`, `last hour`) over `5` or `5 of 100`, and a used-up limit says `resets in 53 minutes` in the warning colour.
- **An indexer's row is its own piece**, swapped by its id. Test, Turn on and off and Save answer with the row; Add answers with the list; Delete answers with nothing and a `Deleted Alpha.` notice, and a button of a row that is gone answers with nothing at all, so the row leaves the page quietly. A row's actions are Test, Edit and Turn off, as on the lists of Settings. Edit is a `<details class="item-edit-box">` whose summary is a cell of the row's first line (the group and the details are `display: contents`), with Edit and Close in one cell so it keeps its place; the form takes the row's width below, with Save, Test connection and Delete last, which asks `Delete Alpha? Sonarr, Radarr and Lidarr stop searching it through fusenet.` There is no Cancel: Close and Escape cancel. A refused Save answers 422 with the row again as it is saved, the form open with what was typed (`view::Form`), and the sentence under the field with `aria-invalid` and `autofocus` (`X-Fragment: 1` tells the script to swap it); the form holds what was typed, the key too (D57), but a mask at fault is emptied, since it is no key at a new address. A Save that changes how the indexer is reached says what the test found after `Saved.`: `Test passed.`, or `Test failed.` when the row shows the error. The page asks for its list every 30 s unless a form is open, and that answer never tests an indexer by itself.
- **An indexer nobody has asked tests itself** when the page loads it (`hx-trigger="load"` with `auto=1`), which fetches its caps and tries its key; that test prints no result line, only the chip. One that was never asked, is on and has no error or hold is the only kind; a failed test holds it or keeps its error ("Test failed"), so it does not test itself again. Test lifts a hold first, as Prowlarr's `testall` does.
- **Keys.** A key is typed only for a new indexer or to replace one. The field of an existing one holds `**********`, and that or an empty field keeps the stored key. A key that comes from `api_key_env` or `api_key_file` is not edited here: its field is disabled and says `From the environment variable IDX_KEY. Change it there.`, and a typed one is 422.
- **A test tries the key.** `Indexers::test` (Test, Test all, a Save that changes how the indexer is reached, Prowlarr's `testall`) lifts the hold, fetches the caps, then sends one `t=search&limit=1` with the key and judges it as a search, so a refused key is `Key refused` at once. That search counts against the user's own search limit and is not sent when the limit is used up; it writes no event, so the history Prowlarr's clients read is as before. A cached search is keyed by the indexer's address and API path (`upstream::cache_key`, the aggregate's `request_key`), so a search after an indexer moved asks it again.
- **What the form can change** is the name, the address, the API path, the key, the priority, the search and grab limits with their unit, and `allow_private`. `timeout`, `additional_parameters` and `download` stay as the file has them. A new indexer's table has only what is not the default.
- **An id is never given twice**: the page makes the client record the ids in the settings before it picks the next free one and before every write, so a delete followed at once by an add gets a new number.

### Tests of the Search and Indexers pages

| File | What it proves |
| --- | --- |
| `fusenet-cli`'s `tests/serve_ui_search.rs` | Three fake indexers behind the real server: the form, no indexer asked before a search, the rows against `GET /api/v1/search`, each row's size, age, category and landing category, the category as the type and the request each indexer gets (an old `type` too), `S01E03` read from the text, season and episode with a category that is not TV, the Previous and Next pager, a grab and the state that follows it to Completed, two grabs of one release at once that add one job, the grab-into menu of each row and the Goes in cell it swaps, a refused grab as the row's cell, no blame on failed indexers unless all failed, the filter's labels and the form off with no indexer, marks by release, NZB and name, a release that cannot be had, an indexer that fails and all of them, the note of each hold's cause (a server error, a timeout, the indexer's own limit, the user's own limit) the same on the search that held it and the next, hostile titles and errors and no key on the page, the token, the same site and a signed-out visitor |
| `fusenet-cli`'s `tests/serve_ui_indexers.rs` | The list and its health, a hold and Test, a refused key, each hold's chip and plain words (a server error in the indexer's own words, a port nothing answers at on every page, the user's own limit used up, no API at the path leaving Test failed), adding by address and from a preset (the file differs by one table, live at once), ids never reused, an edit that keeps the key and applies at once, a private address and its warning, a key from the environment, off and on, every sentence of what is wrong and that nothing was written, the toolbar with Add and Test all, Test, Edit and Turn off in a row and Delete last in the form with its question, a row that is gone leaving quietly, the add that tests first with Add anyway, names and addresses in use refused, a refused edit marking its field, Saved, Test connection, the counts as a label over a number, the list's refresh that tests nothing, an indexer that is not there, the token on every button, hostile names and a valid file, no key in any answer |
| `fusenet-cli`'s `tests/serve_ui_sources.rs` | A release that three indexers list, through the binary: one row with a badge that counts and names them, the disclosure's copies (indexer, age, size, grabs) and their Grab addresses, the feed, `/api/v1/search` and the page agreeing on each release's best copy and the API having no field for the others, same-title posts that are not the same post next to each other, hostile titles and indexer names as text, the marks of a job and the source it came from; a grab that takes the best copy, one whose best copy was taken down (the job linked to the copy used, the history naming its indexer, each try written down), a page that is no NZB, every copy refused (a line for each source and its reason, no job), an indexer that is held skipped without a request, the grab limit counted for each try, a copy grabbed alone and not replaced, fusenet's own failure ending the grab, a category picked, links that name copies wrongly, and a row with one source as it was |
| `fusenet-cli`'s `tests/serve_ui_browser.rs` | Hostile titles from an indexer as text in the DOM, and a grab from the browser to Completed; the Indexers page testing itself, adding, editing (a refusal in the notice), switching and deleting |
| `fusenet-cli`'s `tests/serve_ui_search_sort.rs` | The table's sort through the binary: every column both ways with a tie, a missing value and a zero among the grabs, the way a column starts, the header links (the column in use reversed, the others at their first way, the whole search kept, the first page), the form carrying the sort, a 120-release indexer paged through once with Newer and Next keeping the sort, a 400-release indexer whose oldest 100 have the most grabs and are not in the sort (the note, the three pages the indexer was asked for, none for the next sort), a search the window covers whole, a bad sort or order as a sentence and no request, grabs as the sum over a release's sources with each source's own in the disclosure, hostile titles, and the feed and `/api/v1/search` unchanged |
| `fusenet-cli`'s `tests/serve_ui_search_sort_browser.rs` | Headless Chrome: the table as wide as the page's content at 2000 and 1280 pixels and on a phone with no sideways scrolling, a click on a header reordering the rows and writing the address, a second click reversing it, a reload keeping it, a grab leaving the rows where they are, every sort link on screen on a phone, no CSP violation or script error in light and dark; the page photographed into `target/verify-evidence/search-sort/` |
| `fusenet-cli`'s `tests/serve_ui_sources_browser.rs` | Headless Chrome on a release with three sources: no CSP violation or script error in light and dark, on a desktop and on a phone, with the disclosure closed and open, nothing wider than the window, a copy grabbed from the disclosure and the row following it with the copy's Grab gone, a grab that fell back, every copy refused in the row, the grab-into menu and the Goes in cell, the form as one row with Season and Episode for TV only, the phone's Filters, one-line cells at 1280 and 2000, a phone indexer row, Find in the address, Edit keeping its place, Delete by name, Test all, a refused edit and Add anyway in the page, hostile names as text; and the page photographed closed and open in each of the four into `target/verify-evidence/search-sources/` |
| unit tests | `form.rs` (every way a query is wrong, the sort in the link), `order.rs` (each column both ways, a missing value, ties, the sum of grabs, every way an address names an order, what a click asks for), `sources.rs` (every way a list of copies is wrong), the markup of both pages and their escaping, the rows that share a title, which job stands for a release with several copies, `release.rs` (what a refused grab says), `indexer_edit.rs` (every change, on a file with comments and an inline list), `store/marks.rs` (which job stands for a release, and whether it was grabbed from it) |

### The numbers of the UI

**Measured** on the development machine (a Framework 13 on a 27 W charger, `powersave`, core clocks 605 to 2,767 MHz, load average 0.5 to 9 from other builds), headless Chrome 158 at 4x CPU throttle, the debug and the release server. Each row is a run of `serve_ui_load.rs` and not a median of seven: the machine was not quiet enough to say more than this. The limits are named in each row.

| What | Result | What limits it |
| --- | --- | --- |
| The Queue page, 300 rows, a real engine downloading one job, 30 s trace: the longest main-thread task | 11.3 to 13.1 ms in the four runs with no garbage collection in the window (0 tasks over 16.7 ms); one run had a V8 mark-compact of 17.0 ms and one of 25.0 ms (counted apart); one run, at load 7, had four rendering tasks (`BeginMainFrame`, layout and commit) of 16.7 to 24.7 ms | V8's collection of a page of about 7,000 elements, and style and layout of a changed row at 4x |
| One update a second: the main-thread time of a message (tasks within 250 ms, summed) | 7.9 to 10.4 ms at the median, 17 to 70 ms at the worst | The same |
| A job deleted and one appended (an edit of the list) | The longest task is 9 to 13 ms; 23 ms in the run at load 7 | `ParseHTML` of one row, and an htmx swap |
| A reorder (one row moved in a queue of 300, sent as the row and a `place` message) | Longest task 7.8 ms at load 1.4 and 10.6 ms at load 40, none over 16.7 ms, in a 3 s window at 4x. Before, with the whole `<ol>` sent again: one task of 288 ms, then 36 ms and 70 ms, in a run at load 11.9; the five earlier runs had a first task of 203 to 346 ms | The move is a DOM `insertBefore` of a node the page has; the cost that was is htmx's swap of 300 children (parsing 41 ms at 4x, `htmx.process` 37 ms, `htmx.swap` as a whole 319 ms, measured by hand on the same page). The row that changed priority is still markup, one row of it. One run at each load; the whole frame test passed at load 1.4 |
| Server CPU (release), idle, one stream open, 60 s | 0.083 to 0.117 % of one core, against 0.050 % with nobody watching | The hub's tick: `statvfs`, the pause, a comparison of the queue |
| Server CPU (release), 300 jobs waiting and nothing moving, 50 streams open, 60 s | 0.117 to 0.150 % of one core in four runs at load 0.6 to 2, against 0 to 0.10 % with nobody watching over 30 s (the budget is 0.2 %, asserted on the whole, as the plan words it; before the dispatcher kept the rows it read and the streams' timers shared a beat, 0.267 % and a failure) | The hub's tick each second (the pause, `statvfs`, 300 rows built and compared), and the wake of the runtime for each timer. The tick is the same for 1 stream or 50; a reading is 10 ms of CPU a tick, 0.017 % of a core over 60 s |
| Server CPU (release), one job downloading and 299 waiting, 50 streams, three rounds of 15 s with and without | 0.133 % at the median in one run (the third round was lost to the job finishing) and 0.333 % in another at load 7, with rounds from 0 to 0.87 %, and 0.267 % (rounds of 0.200 to 0.267 %) at load 0.4 after the changes above; the server alone used 0.6 to 1.5 % of a core | The streams: a write each second. **The 0.6 to 1.5 % with nobody watching is the dispatcher and the engine with 300 jobs queued, not the UI, and is worth a look when `serve-idle` is built** |

The 50-stream and the idle assertions are made only in a release build, where the plan's 0.2 % budget is meant (a debug server costs three to ten times as much and the tests say so). The frame test asserts no main-thread task of the page's own over 16.7 ms, and prints the garbage collections it sets aside. What the CPU test did not run: a client on a phone, a GPU, the 1x control, and seven interleaved runs.

## SABnzbd Tier 2 (M9)

The SABnzbd half of M9 is in [`docs/sabnzbd-tier2.md`](docs/sabnzbd-tier2.md), one section for each group of modes: what each answers, the decisions the plan left open, and the tests that hold it. How a request reaches them is [the SABnzbd mapping](#sabnzbd-mapping) above and [the dispatcher](#the-dispatcher) below.

| Modes | Where | In the code |
| --- | --- | --- |
| `set_config`, `del_config`: a category (`name`, `dir`, `pp`, `priority`, `newznab`) and the `misc` keywords `no_dupes`, `history_retention*`, `download_free`, `bandwidth_max`, `default_pp`; everything else is `not allowed` | [`set_config` and `del_config`](docs/sabnzbd-tier2.md#set_config-and-del_config) | `http/sab/set_config.rs`, `config_edit.rs`, `config_writer.rs` |
| `queue` `rename`, `sort`, `purge`, `change_complete_action`; `switch`, `change_cat`, `change_opts`, `change_script` | [The queue and job edits](docs/sabnzbd-tier2.md#the-queue-and-job-edits) | `http/sab/edit.rs`, `http/edit.rs`, `domain/order.rs`, `Store::reorder` |
| `get_files`, `get_scripts`, `translate`, `warnings`, `retry`, `retry_all`, `history` `mark_as_completed` | [The reads and the history side](docs/sabnzbd-tier2.md#the-reads-and-the-history-side) | `http/sab/{info,files,retry}.rs`, `retry.rs` |
| `addlocalfile`: the full key, a file under `[downloads] local_roots`, one refusal for every path that may not be read | [`addlocalfile`](docs/sabnzbd-tier2.md#addlocalfile) | `add/local.rs`, `http/sab/add.rs` |
| `GET /metrics`: Prometheus text exposition format 0.0.4, for the full key | [Metrics](docs/sabnzbd-tier2.md#metrics) | `http/metrics.rs`, `Store::scrape` |

## The outbound client

`outbound.rs` is the one HTTP client every outbound call goes through, with every rule of HP12: `addurl` uses it from M3, and so do the indexer client, the calls to apps and the notifications. Nothing else in the crate builds a `reqwest::Client`.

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
| `Purpose` | `Indexer { allow_private }`, `Metadata { allow_private }` (TVmaze: private only when `[series] metadata_url` is not the default), `Notify { allow_private }` (a service of notifications, by the same rule for its `url`), `App`, `AddUrlFullKey`, `AddUrlNzbKey { allowed_hosts }`: the rows of HP12's opt-in table. An `App` and a `Notify` follow no redirect, the others at most 5 |
| `Refusal`, `Setting` | Why a call was not made. `Private` carries the `Setting` to change (`allow_private`, `metadata_url`, `url`, `addurl_allowed_hosts`) and its message names it. `Never` and `Scheme` name none, because none helps |
| `BodyCap` | `Nzb` 100 MiB, `Rss` 16 MiB, `App` 16 MiB, `Metadata` 8 MiB, `Caps` 1 MiB, `Notify` 64 KiB, all counted after decompression |
| `Error` | `Refused`, `BadUrl`, `TooManyRedirects`, `TooLarge`, `Decompress`, `TimedOut { after }`, `Failed { cause, at, text }`. No variant holds a URL and every message has been through the redactor. `Failed` keeps what the chain of causes comes to (`Cause`: `ConnectionRefused`, `NoSuchName` from the resolver, `NotTls` and `Untrusted` from rustls, `Other`) and the host and port. `Error::plain(what)` is the web UI's sentence for it ([below](#hold-causes-and-plain-words)); `Display` is the raw text, for the log |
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
- **An app's reply** is read under `BodyCap::App`, 16 MiB: the plan names no cap for it, and an indexer weighs 8 KB in Sonarr's list, so a hundred of them pass 1 MiB.
- **A `Location` the HTTP layer cannot turn into a URL with a host** (`file:///x`, `data:...`) is never offered to the redirect policy, and the 3xx comes back as the `Reply`. Nothing was fetched from it.
- **HTTP/1.1 only**, because the workspace's reqwest has no `http2`. The user agent is `fusenet/<version>`. The user name and password of a URL are not logged.
- **One log line per call**: `debug` with the status and size, `warn` with the error. The URL in it is redacted by value and by name, with its user name, password and fragment dropped.

### Tests

- `tests/outbound_address.rs`: one test per row of HP12's class table, each with the addresses just outside the row, one per embedded-IPv4 form (mapped, compatible, NAT64 `/96` and `/48`, 6to4), and the spellings of `127.0.0.1` and `169.254.169.254` the URL parser reads.
- `tests/outbound.rs` runs against real listeners (`tests/outbound_support/`, which counts connections, not only requests): an NZB-key `addurl` to `127.0.0.1`, `[::1]`, `[::ffff:127.0.0.1]`, `2130706433`, `0x7f.1`, `0177.0.0.1`, `localhost` and `0.0.0.0` is refused and the listener is never connected to, and the same spellings reach it with the full key. It also holds the opt-in table, a redirect to `169.254.169.254` however its `Location` is spelled, no `Referer` and the second hop's query being the `Location`'s, 5 hops and not 6, no redirect for an app, and a child process with `HTTP_PROXY`, `HTTPS_PROXY` and `ALL_PROXY` set that refuses and never contacts the proxy. The words of `Error::plain` are each made from a real failure: a port nothing listens at, a `.invalid` name, `https` to a plain HTTP port, the fake indexer's certificate, an idle clock that runs out, and a private address.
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
| `Watcher::new(live, adder, store).asked_by(app.scan_now()).spawn()` | `serve.rs`, once the listener is up | The task of [the watched folder](#the-watched-folder): it reads `Snapshot::dirs.watch` at every poll, adds through `Adder::watched`, and ends when the store closes |
| `Store::retarget(&id, wanted)` | `store/commands.rs` | Numbers a folder against every row and the disk. The dispatcher's `OutputExists` re-pick is one call with the target that was refused |
| `StatusInput::paused`, `pause_left` | `http/measure.rs` | Read from `Store::pause_state()`, so `queue` shows the pause that `mode=pause` wrote, and not one that has run out |
| `sab::Need::Act` | `http/sab/mod.rs`, `http/api.rs::act` | The actions of `queue` and `history` that M3 builds. Pause, resume and delete go through the dispatcher; a priority is `Store::set_priority` and a wake |

## Connecting apps (M10)

Settings, Apps connects Sonarr, Radarr and Lidarr in one step: fusenet becomes the app's Newznab indexers (one for each of its own, with the feed key) and its SABnzbd download client (the full key), makes the category if it is missing, and keeps them in step. [`docs/connect-apps.md`](docs/connect-apps.md) has the flow, what is written in the app, the diff, every decision the plan left open, and the tests.

| Module | Owns |
| --- | --- |
| `domain/appsync.rs` | Pure. `Wanted`, `Owned`, `RemoteClient` and `RemoteIndexer`, and `plan_client` and `plan_indexers`, which say one `Change` for each entry: create, update (with the fields that differ), keep, delete, forget, wait. Whose entry it is: the row of `app_remote`, else an address that is unmistakably fusenet's (adopted), else the user's, which is never touched |
| `apps/arr.rs` | The calls a sync makes of an app, through `Outbound` of `Purpose::App` (no redirect, private addresses allowed, the key in the query), with the app's own words when it refuses |
| `apps/wire.rs` | An app's JSON as the diff reads it, and a new or changed entry as the app's own schema writes it, filling only the fields fusenet sets |
| `apps/mod.rs` | `AppSync`: the probe, `run(app, Sync \| Test \| Disconnect)` under one lock, the sweep every 6 hours and 20 seconds after start and when the settings signal a change, which syncs every app at once, the next try of an app that could not be asked (after 1 minute, then twice as long each time, up to an hour), and the report of each app's last run |
| `store/apps.rs` | `app_remote` and its key digests |
| `http/ui/settings/apps.rs` | The page and its six buttons |

`ConfigWriter::follow_up` signals the syncer through `Applied::apps`: an `[[app]]`, an app's key, the full key, the feed key, or an indexer's number, name, state or priority changed, by the UI, the config API's `set_apikey`, `fusenet auth rotate-key` and a reload, or an edit by hand and a reload. The NZB key is no reason, since no app holds it.

## Seerr

`src/http/arr/` answers the part of Sonarr's and Radarr's `/api/v3` that Seerr 3.5.2 uses, below `/sonarr` and `/radarr` (row 17, the full key). [`docs/seerr.md`](../../docs/seerr.md) is the page for its user. The rules are the services': `series/request.rs` and `movies/request.rs`.

| Module | Owns |
| --- | --- |
| `mod.rs` | `Arr` (which app), the endpoints and their methods, `Refusal` (a 404 says gone, a field that cannot be had is Sonarr's validation list, anything else is a `{"message": ...}`), the root folder, tags, and `page`, the redirect of Seerr's links |
| `series.rs`, `movies.rs` | A show and a movie as the app writes them, watched or not, and what is read of the ones Seerr sends |
| `queue.rs` | The live grabs with their jobs. A season pack is a row for each of its episodes with one `downloadId` |
| `profile.rs` | The quality profiles. Seerr stores the number of one, so a number never changes its meaning |

- **`tvdb:N` of a watched show asks nobody.** For any other, `Tvmaze::show_by_tvdb` follows TVmaze's own lookup by that id.
- **A TheTVDB id is of one show.** The write that gives it to one takes it from any other. One that TVmaze says no more is kept (`series.tvdb_kept`), and TVmaze is asked whose it is when somebody asks by it. Two shows of an older store that share one are both left alone (`SeriesError::TwoShows`).
- **A PUT of a series only adds.** Seerr looks the series up, turns seasons on and sends all of it back, and another request or a person may have changed the show in between. A season that is off in it stops nothing, and what the show is wanted in stays; `monitored: false` of the show stops it. The same holds for a movie.
- **A lookup calls the seasons monitored that are wanted as a whole** (`series_asked`), and the other answers those with a monitored episode. A season of which a person picked single episodes comes back turned on when it is asked for, and so is told from one that Seerr only sends back.
- **A show nobody watches has no monitored season** in the answers. A request for it then watches the seasons asked for and no other (`Store::ask_seasons`), and takes later ones only when a POST says `monitorNewItems: all`.
- **A new episode of a season that is wanted is monitored**, whatever is on beside it, and also after TVmaze dropped the season for a while. A request makes a season wanted, and so does a person who turns the whole season on; turning it off ends it, and single episodes do neither. For any other season `series.monitor_new` decides as ever, and `series.by_season` says that it is for a season that starts later, which is wanted from its first episode. All of it is of migration 022.
- **The counts of a season** leave out the specials with no number, which are never wanted: with them no season would be complete.
- **`titleSlug` is the number of the show or the movie here**, since Seerr builds its link from it.
- **A read that fails is a 500**, never a 404 and never an empty list: Seerr takes the first as gone and the second as nothing left.

`fusenet-cli`'s `tests/serve_seerr.rs` makes Seerr's calls in its order and judges the answers as its scanner does; `tests/series_request.rs` holds what a refresh does for such a show.

## Additional library roots

In **Settings → Import**, choose **Add library root**, select Movies or Series and enter an existing absolute folder. The server checks that the folder is writable and separate from its work and data folders. Use the folder’s **Preview** button to match files already there. Applying a preview leaves the files in place and adds unmonitored titles.

When importing a Sonarr or Radarr catalogue, select the local root next to **Preview**. The selection applies to that page and follows **Previous** and **Next**. If a file or the selected folder changes before import, review a fresh preview. Each episode number must match the TVmaze record for the chosen show.

Seerr lists the category first and each additional library of the same kind after it. New requests can select any of those folders. Updates to a watched title keep its current location.

When adding a title from search or Discover, select the folder on its row. **Default root** follows the category setting. An additional root stays assigned to the title across restarts. Its downloads go to `.fusenet` inside that folder and the watcher files the video there. An unavailable folder suspends grabs for its titles. **Remove root** unregisters an unused folder and leaves its files alone.

## Discover and browse titles

Open **Movies** and choose **Discover**. Browse popular, top rated or upcoming movies, or enter a public TMDB list, collection, actor or director ID. A movie page links to its collection, directors, cast and recommendations. The count on a collection shows how many of its movies have files in the library.

Choose **Follow** on a collection, director, actor or public list to watch for new movies each day. The default records existing entries without adding them. Choose **All movies and future additions** to add missing titles too. The watcher reads one page and adds at most one movie per step. Each add wakes the next step. An existing movie keeps its settings, and removing a movie keeps that follow from adding it again. **Unfollow** cancels pending additions and keeps the movies already added.

For a one-time import, open **Import watchlist** and paste an IMDb CSV export with its `Const` column or a Trakt JSON array with `movie.ids.tmdb` or `movie.ids.imdb`. Each batch can contain up to 500 rows and must fit the 64 KiB encoded form limit. Only movie IDs and your settings enter the queue. The watcher checks IMDb IDs against TMDB and skips TV entries. **Clear queue** cancels the remaining imports and clears unmatched IDs. Movies already added keep their settings.

**Search from** controls automatic searches on each movie. **At home** uses the first digital or disc release in the configured region. When neither is known it waits 90 days after the cinema release. **In cinemas** accepts the first cinema or home release. **Announced** starts immediately. A manual search can run at any time.

Both **Series** and **Movies** have a **Posters** view. Select a poster for the synopsis and cast, or the title for its page. Only the poster view requests images. The server fetches them without the API key, from the provider's image host or the configured metadata mirror. **Download NFO** on a title page exports the saved metadata as `movie.nfo` or `tvshow.nfo`. It leaves the library unchanged.

## Watched series

`fusenet serve` watches TV shows the way Sonarr does. [`docs/series/plan.md`](../../docs/series/plan.md) is the plan; this is what exists of it: the store, the TVmaze client, the service, [the watcher](#the-watcher) that searches, grabs and imports, and [the Series pages](#the-series-pages) built on them.

| Module | Owns |
| --- | --- |
| `store/series.rs` with `store/series/refresh.rs`, `grabs.rs`, `replace.rs`, `searches.rs` and `titles.rs` | The six tables of migration 011, the two indexes of 012 and `series_title` of 019. A show is stored with its episodes and its other titles in one commit; a refresh that lists no episode changes nothing of a show that has some; a refresh matches episodes by TVmaze's id (then by season and number for an episode TVmaze gave a new id, never for a special with no number) and moves renumbered episodes out of the way of `UNIQUE (series, season, number)` first; `settle_series_grab` writes a job's files, the block and the searches for what is left, and the settling, in one commit and answers `false` the second time. The reads of the pages: a show with its episodes, its specials with no number apart, its live grabs and the grab of each episode settled last (`series_episodes`); the searches that wait and one search's row (`waiting_series_searches`, `series_search_row`); what became of the last search of the show, each season and each episode (`LastSearch`, `store/series/searches.rs`); the shows that want episodes, by the air date of the newest (`wanted_shows`, by `episode_missing`), and the episodes that air soon across shows (`upcoming_episodes`, by `episode_airs`), each index named with `INDEXED BY` |
| `domain/series.rs` | `SeriesId`, `EpisodeId`, `SearchId`, `Monitor`, `AddHow`, `SeriesTarget` (an episode carries its show), `GrabOutcome` (imported, or the `BlockReason` its release was blocked for: `Removed`, `Failed` with the `FailKind`, `NoVideo`), `episode_state`, the one pure function that works an episode's state out, and `counts_as_aired`, the rule of the `had/aired` counts |
| `series/tvmaze.rs` | `Tvmaze`: `search(q)`, `show(id)` and `show_by_tvdb(tvdb)` through `Outbound` (`Purpose::Metadata`), with the URL read from the live settings at each call and a typed `TvmazeError` (`Unreachable`, `RateLimited`, `NotFound`, `Status`, `Malformed`). `show` makes three calls: the show, its episodes with the specials, and its other titles, which it can do without |
| `series/mod.rs`, `add.rs`, `model.rs` | `Series`, the service, and the types of what it reads: `ShowSummary`, `ShowDetail` (the show, its episodes in order and its specials with no number), `EpisodeView` (with the grab settled last and the file), `SpecialView`, `Hunt` |
| `collect/` | What series and movies share: `Library` (the folder of a category, its `.fusenet` folder where a job grabbed for it is published, `INCOMING`, and whether a full path is there), `files.rs` (the videos of a finished job, `place`), `offers.rs` (the posts of the indexers as `choose` reads them), `step.rs` (what stops a watcher, how long a failed import waits), `stand.rs` (what becomes of the file that is there when a release is imported, and a free name beside it; the movies' import uses it, and the shows' has its own copy still) and `replaced.rs` with `store/replaced.rs` (the files that [gave way](#upgrades-and-replace)) |
| `movies/`, `store/movies.rs`, `domain/movie.rs`, `http/ui/movies/`, `http/ui/settings/movies.rs` | Watched movies ([`docs/features/plan.md`](../../docs/features/plan.md#movies)): `Movies`, the service (`add.rs` looks up, adds and refreshes, `tmdb.rs` is the client of TMDB), and `movies::Watch`, its watcher (`hunt.rs` the searches, the feed and the grabs, `import.rs` the file). A movie's state is worked out from its days, its file and its live grab. A page's poller is two hidden elements: `movies-poll` stays and hears a Search, `movies-shown` names the rows as the page has them and asks every 2 seconds while one moves. A better copy and Replace are as a show's ([Upgrades and Replace](#upgrades-and-replace)). `http/ui/watched.rs` links the category of a job to the movie or the episode it is of |
| `series/watch.rs`, `hunt.rs`, `import.rs` | The watcher: `Watch`, the task `serve.rs` spawns, and `Stepped`, its form for tests; `hunt.rs`, which asks the indexers for the queue of searches and the feed and grabs what `choose` picks; `import.rs`, which files the videos of a finished job in the library |

`Series` is `Clone`, held by `AppState` (`app.series()`), and has no task of its own: it does what it is asked and wakes the watcher through `wake()`. [The watcher](#the-watcher) is the task.

| Call | Notes |
| --- | --- |
| `lookup(q)`, `add(tvmaze, AddHow)`, `remove(id)` | `add` is refused with `Already(id)` for a watched show. It stores the show with the files its folder in the library holds (`import::on_disk`), in the commit that queues its first search: what an import would find for an episode (an empty file is none), read in `spawn_blocking`, with no link followed and nothing changed. A show whose name another has is looked for in the folder it gets (`SeriesAdded::Elsewhere`). It makes the `[series] category`, folder named like it and no Newznab category, if the file lacks it: a grab that names no category never lands in the library |
| `refresh(id)`, `refresh_due(now)` | `refresh_due` reads at most 3 shows a call, three calls of TVmaze each, the least recently read first: those not read for 12 hours, and those whose other titles it did not get 15 minutes ago. It stops at the first failure that says TVmaze is down, and leaves a failed show alone for 15 minutes. It takes `now` so a test's clock decides |
| `set_monitored(SeriesTarget, bool)`, `ask_search(SeriesTarget)` | A show, a season or an episode of a show; an episode that is not the show's is `NotFound`. A show's toggle sets `series.monitored`, whether the show is watched, and leaves each episode's own flag; a season's sets its episodes'. `ask_search` is a person's ask (`Asker::Person`): with no indexer on it is `NoIndexer` ("No indexer is on.") and queues nothing. It writes a row of the queue, which the watcher reads with `Store::queued_series_searches` and finishes with what it found, and notifies `wake()` |
| `set_wish(SeriesId, Wish)` | What later grabs of the show are of, and whether a lower resolution is taken until the wanted one is found and a better file replaces the one that is here. Every file stays until then, and nothing is searched for because of it |
| `set_numbering(SeriesId, Scheme)` | How the names of the show's releases are read and how the indexers are asked for them, whatever TVmaze says later: [Daily shows and anime](#daily-shows-and-anime) |
| `titles(id)`, `add_title(id, &str)`, `remove_title(id, TitleId)` | The other titles of a show, each with its source and its `Standing`: whether a release that has it is the show, is it with an id, or never. `series/titles.rs` works that out from every watched show at once (`Names`), once a step of the watcher. Adding or removing one searches for nothing. The rules are in [the plan](../../docs/features/plan.md#other-titles) |
| `replace(SeriesId, EpisodeId)`, `keep(..)` | Another file in the place of the one the episode has, or that one after all: [Upgrades and Replace](#upgrades-and-replace) |
| `set_category(name)`, `library()` | `set_category` writes `[series] category` through the config writer, as the file spells the name, and refuses a name that is no category (`NoCategory`). `library()` is the `Library` of `collect`: the series category's folder, resolved as every job's is (`add::choice::output_dir`), its `incoming()` folder `.fusenet` in it, where the adder publishes a series grab's job, and `is_there()`, false while a full path is not a folder |
| `shows_of(jobs)` | For the Queue and History, whose rows link a job's category to its episode: the `ShowOfJob` of each job that a show grabbed, with its title and `path()`, the address of its first episode's row (`/series/7#episode-12`). One read for all of them, and none when the watcher grabbed none. The live stream asks when it reads the rows again, not every second, and after a show is removed (`Hub::show_left`) |
| `list()`, `detail(id)` | For the pages, which group a show's episodes into seasons. The counts of a show: `had` is the episodes with a file; `aired` is those that `counts_as_aired` (a file, or aired with a number, monitored or not), so it is never less than `had`. The list counts in SQL, which a test holds to the rule |
| `wanted(limit, offset)`, `upcoming()` | For the Wanted and Upcoming pages: the shows that want an episode (looked for, aired, no file and no live grab), the one whose newest such episode aired last first, each with the episodes it misses (`Store::series_missing`; one that is numbered through its seasons with all of them), and how many shows and episodes there are; the episodes across shows that air in the next `UPCOMING_DAYS` (14), the soonest first |
| `hunt(id)` | For the watcher: `Hunt` is the wants, the show as `choose` reads it (its keys, ids, year, country and resolution), the row of each episode by season and number, and the blocked titles, from one read |

Decisions the plan left open:

- **An episode's state is never stored.** `episode_state` decides it from the file, a live grab, the air date against the clock and whether it is looked for, in that order, so a grab shows `Grabbed` even when the clock says the episode has not aired. An episode is looked for when its show is watched, it is monitored itself and it has a number.
- **A show is watched apart from its episodes.** `series.monitored` is the show's toggle; turning it off wants nothing and leaves each episode's flag, so turning it on again wants what they said. `series.monitor_new` is the rule for the episodes TVmaze adds: `All` and `Future` take them, `None` does not. A show added with `None` is watched, so an episode monitored by hand is wanted. `All` queues a search of the whole show in the commit that stores it.
- **A special TVmaze gives no number** (`significant_special`) is stored with a NULL number in its season, listed under Specials, and never looked for. The store reads it apart from the numbered episodes, so the watcher and the import never see one. Insignificant specials are not read.
- **A show keeps its network's country** (`network.country.code`, else the web channel's), which `choose` reads so that a release's `US` or `UK` after the title names the right show.
- **The folder** is `Title (Year)` through the engine's `folder_name`, cut so that the year stays, `Show <id>` when the title leaves nothing, and `Title (Year) [<tvmaze id>]` when another show has the folder in any case. It is never renamed, whatever TVmaze later calls the show.
- **A refresh deletes a dropped episode** unless it has a file or a release of it is being fetched, and also then when TVmaze gave its season and number to another episode.
- **The queue of searches** holds each ask once while it waits (`series_search_once`), with who asked for it (`Asker`; `note` holds it while the row waits, so the table is as migration 011 made it), and a search is a row until it is finished, so a crash runs it again.
- **What became of the last search** is `LastSearch` (when, and the `SearchResult`): `ShowDetail::search` and `season_searches` are the rows of the searches of the show and of a season, for the week they are kept. `EpisodeView::search` is of any search that looked for the episode, whoever asked: `episode.searched` with the grabs since, or a later search of it, its season or its show that no indexer answered.
- **Ids are never reused** (`AUTOINCREMENT`): the link to a removed show finds nothing.
- **The title key** is `title::key` of the title, which already leaves out a year that ends it, so the show has the one key.

### The watcher

`Watch::new(app).spawn()` is one task. It steps at once, then every minute or when `Series::wake` says so, and ends when the store closes. Beside the steps it settles alone: at each tick, and when `Store::job_changes`, read every 2 seconds, moved, so a step that waits for TVmaze or an indexer holds no import up. `Watch::stepped()` has no clock: a test calls `step()` and moves the `indexers::Clock` that the service, the indexer client and the watcher all read.

```mermaid
flowchart LR
  step --> settle --> refresh --> due --> searches --> feed
  settle -->|"job Completed"| import["import: videos into the library"]
  settle -->|"job Failed, or gone"| block["block the release's title, search again"]
  refresh -->|"episodes added"| ask["ask a search of the show"]
  due["the schedule: searches due"] --> searches
  searches --> grab["choose, then release::grab_first"]
  feed --> grab
  grab --> rec["the job and its series_grab, in one commit"]
  changes["job_changes moved"] --> settle
```

| Part | Does |
| --- | --- |
| Settle | Reads each live grab's job row (`Store::job`). `Completed` is imported, unless a failed import's wait is not over; `Failed` is blocked as `failed: <kind>`, the job's `FailKind` and not the engine's message; a job that is gone, which the user deleted from history, as `removed`. The grab keeps its `outcome`. History retention keeps a job while a live grab names it, and a retry from History (`moves::retry`) moves the grab to the new job and makes it live again |
| Schedule | `Store::queue_due_series_searches`: a wanted episode is due an hour, a day, a week and 30 days after it airs, then 30 days after `episode.searched`, and one whose file is to be replaced a day and a week after its first file or after Replace, unless a waiting search names it, its season or its show; one search of the episode, or of the season when more than one of it is due, at most 20 a step, those due longest first |
| Searches | `hunt::next` says what a queued search asks next: a show asks for each season that wants something, a season that wants one episode asks for the episode, one that wants more for the season. An ask reads the merged answer a page at a time while an episode it is for has no pick of `choose` at the wanted resolution and the indexers have more, up to 5 pages, then grabs what `choose` picks of all of them; a season cut at 5 pages is asked for each episode it still wants. All of it is one search with one row and one result, and the watcher keeps how far it came in memory (`Begun`) while it waits for the next step. At most 20 asks (pages) a step; those a person asked for are run first. A search the asks ran out on stays in the queue. One no indexer answered ends as `no indexer answered` when a person asked for it, also when the last indexer was turned off meanwhile, and stays when the watcher or an add did; one that an indexer refused (error 200 to 203) and none answered is over, as nothing found. A finished search keeps `finished`, `grabbed` (the episodes that the releases it grabbed hold, so a pack of ten is 10) and `note` for a week. Each search marks the episodes it asked for in `episode.searched` |
| Feed | Every `rss_every`, one `tvsearch` of category 5000 for each enabled indexer, while some show wants an episode or has a file that may be replaced. `Store::series_with_openings` finds those shows by the indexes of what is missing, new or asked for again, and only they are read. The feed is not part of the 20 |
| Grab | `choose` picks, and `release::grab_first` grabs over the copies of the post with the show's `SeriesPick`: the store adds the job and writes its `series_grab` in one commit (`Store::add_series_job`), so a grab that cannot be written adds no job. A release no copy of could be had is left out and the rest chosen again, in the same step, until the search has asked an indexer for ten in vain (`collect::offers::Misses`). When some of the ten are gone, the search stays in the queue and goes on behind them in the next step, all searches together for at most a hundred such releases of an indexer a day. A release grabbed for any show in 14 days is taken |
| Import | `import.rs`: the videos of the finished folder and whether the listing saw all of it, the sample rule, the match of each to the grab's episodes, the name, the move (a rename that never replaces, or a copy through `.fusenet-import.part` with an fsync, not begun without room for it), what a step that ran again finds, and the folder's removal (`Imported::folder_goes`). It never makes the library folder itself |

Decisions the plan left open:

- **A search asks by one id**: TheTVDB's, else TVmaze's, and by `q` only for a show with neither. An indexer that takes none of them is asked nothing by a search (`route`), and is read by the feed.
- **The feed is read only while a show wants something**, and the time of the last read is kept in memory, so a start reads it at once.
- **A refresh that adds episodes queues a search of the show.** It is one search: it asks for its seasons in turn, over as many steps as it needs, and ends once, with the episodes of all of them.
- **A season is one request.** A running season that wants many episodes is not asked for episode by episode; only one whose 5 pages ran out is, after them. A season that wants one episode is a search of it, whose answer is smaller.
- **A search that ran out of asks goes on in the next step.** The ask that was cut short grabs nothing from the pages it read; the next step reads them again from the response cache, so a choice is never made from part of an answer.
- **A release that could not be had blocks nothing.** The watcher leaves it out for the step and chooses again, and the next step may take it, unless its indexer did not have it (a takedown, or a page that is no NZB): that copy is asked for again a day later, since each ask is one of the indexer's grabs. The copies are kept in memory, so a restart asks again.
- **A file already at an episode's name is its file**, for an episode that has none. The import never replaces a file that is not the same byte for byte, nor one that takes the name during a copy, so it takes the file that is there as the episode's, of the quality its name says, and leaves the download where it is.
- **A release of a library is unpacked** whatever its category or `default_pp` says, as a person who leaves that to another program does: the import files the video in it.
- **A library that is gone waits.** A library at a full path on a disk that is not mounted is not made again below the mount point: the watcher grabs nothing and says so once, since a job's publish would make it; an import of a job already there fails, the grab stays live, and the next try after the disk is back imports it. An empty mount point counts as gone too: the first file that is filed leaves `.fusenet/replaced/` in the library and its path in the database (`Library::note`), and so does the first look at a library that has something in it while the database has files of it, as one of an earlier version or of a show that was added with its files. A library that is noted and has neither that folder nor anything beside `.fusenet` and the folders of jobs, as a person's own download of the category has one, is not there (a job that is published on such a mount point is written down, `note_published`, since History may forget it), and neither is such an empty one that is not noted, when the database has a job that was imported into it, as an earlier version leaves. Any other empty folder is a new library. Whoever empties a library leaves the hidden folder, or puts anything in the new one. A search a person asks for meanwhile ends, and the page says `Library not there`. A category that the settings no longer have is such a library (`Library::of`), never the finished folder; Settings, Categories has no Delete for it while a show or a movie is watched.
- **A time after now is no reason to wait.** A machine whose clock was ahead wrote down times that are to come once it is right: a feed, a refresh, a search, an import that waits, an indexer's hold or count, a cached answer and a message count such a time as passed (`collect::step::has_passed`).
- **Unmatched videos stay in place.** The watcher removes a completed job's folder only after a complete listing with no videos left. The folder must be a direct child of the `.fusenet` folder where the job was grabbed. An empty or metadata-only release can go.
- **[Manual import](../../docs/library-and-automation.md#file-a-completed-download-by-hand)** records up to 512 regular, nonempty videos from a completed job that the watcher could not file. The picker at `/system/recover` accepts a job ID, a video index and a watched movie or episode. `collect/manual.rs` checks file identity, destination and library root again on confirmation. `store/manual.rs` records the claim and finishes the catalogue update in the same filing queue as watcher retries. On Linux, a move between disks publishes a synced unnamed file before removing the original. The watcher resumes interrupted confirmations on its next step.
- **A failed import is a `series` warning, written once** while it goes on (`domain::Said`: a trouble is remembered for a week after it was last met), and waits before the next try: a minute, then 5, 15 and 60 minutes, then 6 hours each time.
- **A search a person asks for gets what it names** (`Named`). Of an episode: that one, whether it or its show is monitored, held or its releases blocked, and a release of its own that was grabbed before may be grabbed again; never a pack for it alone. Of a season: its monitored episodes, or every aired one when none is. Of a show: what it wants. No monitor flag changes, and an episode that is here or being fetched is not searched for. The watcher's own searches keep every rule.
- **An episode at its weekly block limit is held.** The feed, the schedule, the searches a settlement queues and the searches of its season and show leave it out; a person's search of the episode grabs it. The hold ends when fewer than the configured number of blocks remain in the preceding seven days. The default is five blocks, including the initial release. That it was given up is told once, though the next failure holds it again.
- **A retried job keeps its grab.** A retry is a new job, or the same job when its script runs again (`run_script_again`); its transaction moves the grab to it when the id changed, makes the grab live again, and deletes the block and the waiting searches the failure's settling wrote.

### Daily shows and anime

`series.numbering` is a `fusenet_tv::Scheme`: `seasons`, `daily` or `absolute`. The add takes TVmaze's (`tvmaze::Show::numbering`), a refresh fills it only while it is NULL, and Numbering on the page of a show sets it. `Hunt::wants.numbers` says which episodes a day or an absolute number is, from the rows of the show at that moment, so an episode TVmaze adds or renumbers moves the count at the next look and no grab that is made.

- **Asked** (`hunt::requests`): each request until every episode the ask is for has a pick. A daily episode as `season=2024&ep=01/15`, more of them by their years, the last two; an anime episode as `t=search&cat=5070&q=Title 07`, more of them by the title. The seasonal request is last. A request an indexer refuses is passed over for the next.
- **Imported** (`import::naming`): the names of the files are read by the scheme that makes the release's title the episodes of the grab, which is the one it was chosen by. The files of an anime's season may count from 1 when none of them is an episode of the job by the count. Two files with one number and one version, and a file with another title than the rest (an OVA), are no episode.
- **An episode TVmaze no longer lists** that stays for its file loses its number in a show that is counted, and is listed as a special. `set_numbering` to `absolute` clears `refreshed`, so that the next step does this for a show that was numbered by seasons.

### Upgrades and Replace

What holds at every instant, a crash included: the old file or the new one of an episode or a movie is whole in the library or in `.fusenet/replaced/`, and nothing is moved or removed but a regular file at the path and of the size fusenet recorded.

The table and the rules under it are written for an episode, and hold for a movie: `movies/import.rs` places its file, `Store::settle_movie_grab` settles it as a `MovieEnd` says, and `Movies::{replace, keep}` are its Replace and Keep. Both watchers call `retire`, which has them take turns (`Store::retiring`), as the rows are of one table.

| Step | Where | After a crash here |
| --- | --- | --- |
| 1. The new file is placed under a name no file has, then synced with its folder | `series/import.rs`, `collect::files::{place, make_sure_of}` | The old file is the episode's. The next step finds the new one by its name, its quality and its not being anybody's |
| 2. One commit: the episodes have the new file, and each old path that none of them has any more is a `replaced_file` row | `Store::settle_series_grab` | The row says the old file is to go |
| 3. The old file goes to `<library>/.fusenet/replaced/<row>/<name>`, and `moved` is set | `collect::replaced::retire`, at the end of each settle | It is found in its folder, and `moved` is set then |
| 4. A week after `moved` it is removed, with its folder, and then its row | the same | The row goes |

- **What replaces a file** is `fusenet_tv::upgrade::Wish::beats_scored`. The picker checks the existing file when choosing a release. The importer repeats that check against the current file and rules. The window is judged at the time of the grab, so one that closed during the download does not waste it.
- **A file that is not as it was recorded is a person's.** Another size, a link or a folder at the path: the import files nothing, the episode takes the file that is there with no first time, so nothing upgrades it by itself, and `replaced/` gets nothing. A file that is gone leaves nothing to move, and the new one is filed. A file of the same size as the recorded one cannot be told from it.
- **A release a person picked on the Search page is always filed** (`Stand::of`). A file with `file_placed` that is as it was recorded gives way. Any other is a person's: it stays where it is, the new one gets the next free name, and it is the episode's. `file_placed` is written with each file: 1 by an import that placed it, 0 for one that was found or that a person changed. `file_first` cannot tell them apart, as a file that came by Replace in the place of a person's has no window.
- **A release that no longer gains** keeps its download in the job's folder, like any video nobody wanted. It is no reason for a block.
- **Replace** needs an indexer, a file and no live grab of the episode (`Fetching`). In one commit it blocks the release the file came from, marks the episode and queues a person's search. A file whose size is not the recorded one came of no release, so none is blocked, and that file is what gives way. The mark outlives a search that finds nothing: the feed is read for the episode, monitored or not, and it is searched for a day and a week later. `keep` takes back the mark, the block and the search.
- **When upgrades stop** depends on the selected [resolution and score targets](../fusenet-tv/README.md#when-a-file-can-change). Automatic replacements raise the resolution or advance the revision of the same quality. With a score target, a release at the same resolution can also win by a strictly higher score without lowering the revision. The picker scores the original release name under the current rules. Missing release names disable this path. A failed upgrade blocks its release and counts toward the same weekly limit.
- **A clock that goes back** keeps a replaced file longer. One that jumps ahead ends its week early; the new file is in the library all the same.

### The Series pages

```mermaid
flowchart LR
  l["GET /series?sort="] --> list["Series::list: tabs, Add, a count, a sortable table"]
  w["GET /series/wanted"] --> groups["Series::wanted: a disclosure for each show, with its count, its Search and its rows"]
  u["GET /series/upcoming"] --> across["Series::upcoming: episodes across shows"]
  a["GET /series/add?q="] --> look["Series::lookup: a count and a table of hits, a form or Added each"]
  d["GET /series/{id}"] --> det["Series::detail: the newest season first, the done ones folded"]
  b["POST buttons"] --> g["guarded_post"] --> run["add, remove, set_monitored, ask_search"]
  run -->|htmx| frag["the part that changed, the season's heading and the show's count out of band"]
  run -->|a form| redir["303"]
  poll["the page's one poller: GET /series/{id}/live or /series/wanted/live every 2 s"] -->|"204, or what differs and a notice"| frag
```

- **No fixed sentence.** A heading, a label, a table header, a button and data carry the meaning. The lines of prose are counts, which `ui_prose.txt` pins as lines made of data (the operator allowed them on 2026-12-08): `N series`, `N wanted`, `N in 14 days`, and `N shows` on a search of TVmaze, so the ceiling is 68. An empty list is its count and no table. The TVmaze credit that CC BY-SA asks for is a link in the header of the results, and each row links the show's own page by its number; a hit that is watched has Added, a link to its show.
- **The tabs** are Shows (`/series`), Wanted and Upcoming. The list sorts by a header's link (`?sort=title`, `status`, `missing`, `next`, after a `-` the other way; `aria-sort` marks the one in use), by title without a leading The, A or An unless the address says otherwise. Wanted is the shows that want episodes, 20 a page, each folded over its rows with its count and its own Search in the heading: one that wants more than 5 starts folded, so that a long show does not bury the rest, and one that wants more than 20 lists the newest 20 and links to its page for the others (`N more`). An episode's code leads to its row on the show's page. Upcoming is the next 14 days, which its count says.
- **The series category** is Settings, Series (`/settings/series`, `http/ui/settings/series.rs`): a select of the file's categories, the series category first while the file has none of its name, and the folder of the chosen one, which is the library, with its full path under it when it is not one. Choosing another category reads its folder again (`?category=`); without a script a folder left as it was shown is not written to the category that was chosen. The save writes the folder first, through `categories::set_folder`, which is the check, the look at the disk and the write of Settings, Categories, then `[series] category`: a folder that is refused is a 422 on its field, and a name that is no category a 422, and neither writes anything. Add needs nothing set first.
- **A show's page** has its seasons newest first and its specials last; a season with nothing to do (every episode had, or aired and not looked for) is a `<details>` folded under its heading, which is the summary. An episode that is here says `Have` with its quality, linked to the job that imported it when that is its last (`SettledGrab::brought`), and the file's path below the library is in its Details, which open under the row. A special with no number has no state to say unless it is to air or is here, and its Search is a link to the Search page with the show and its title; an unaired row, one that is being fetched and one that is here have no Search.
- **A fold is the person's.** A season, and a show of Wanted, that was folded or opened by hand stays so over the swap of the show's toggle and, in the same tab (`sessionStorage`, by the page's path), over a reload. An address with `#episode-<id>` opens the season the episode is in and goes to its row.
- **An answer is the part that changed.** A button is `hx-post` with the token in the page's header. The show's Monitored answers its seasons (`#seasons`) with its own button out of band, a season's its rows (so its fold stays) with its heading out of band, an episode's its `<tr>` with the season's heading out of band; each sends the show's count (`#show-count`) out of band too, and no other fact: the resolution is a select, and drawing it again would close it under a finger. The select posts to `/series/{id}/resolution` as it is changed, and with a button where no script runs; the answer is a 204 with a notice. A toggle posts the opposite of what it shows (`monitor` or `unmonitor`, so a repeated click is the same change) and has an id, so htmx keeps the focus on the markup that replaces it. A form with no script gets a redirect to the show.
- **A row says what is becoming of its episode** (`State`): an episode that is being fetched has the Queue's own word for its job (`Queued`, `Downloading`, `Paused`), linked to it, with why it stands still (`queue paused`, a hold's words); one whose job is over and not filed yet has History's (`Completed`). One that is missing has why its last grab was blocked, then what its last search came to and when (`Not found 3 min ago`, `No indexer answered`), whoever asked for it.
- **Looked at again** (`lookAgain` in `app.js`). A page on which nothing moves asks for nothing. When it is shown again, or hears the server again, a show or a movie asks by its poller, and a list (`data-list`: Shows, Wanted, Upcoming and the lists of Movies) loads its content again, folded and scrolled as it was left.
- **One poller per page** (`ui/series/live.rs`). A hidden element (`#series-tick`) asks `/series/{id}/live?since=&rows=&searches=` every 2 seconds while a job fetches an episode of the page or a search waits, and nothing else asks. It names when the page was read, each row a job fetches with a digest of what it shows, and each search that waits with its target. The answer is 204 until something differs. Then it is, out of band, the rows that do (a digest that is another, a job the page does not know, a search or the end of a job since the page was read), a delete for a row that is not the show's, the counts of their seasons and the show, the Search buttons of the searches that ended or began, and the poller with its new names. Headings and facts are never drawn again, so no button leaves from under a finger. Another (`#series-poll`) asks the same when a Search is pressed, with the searches that were asked for since (`asked=`), and gives up an answer that is on its way, which knows nothing of the press. Once nothing can change by itself only that one asks, when a Search is asked for: that answer has the event `series-asked`. The show is read whole at each ask, which is one read every two seconds however many rows are followed.
- **A long show is sent in parts.** The page of a show of more than 200 episodes has the rows of its newest seasons up to that many. Every other season is folded and comes without rows. The poller names those seasons (`later=`), and is answered with their counts alone. Once one is opened, by a person, by a link to one of its episodes, or by a page that opens what was left open, it is named as `open=`, and the page's poller asks at once. That answer has the rows and the poller that follows them, so one look says what every row of the page is; a look that was on its way is given up. Without a script the season is a link to `/series/{id}?season={n}`.
- **Wanted is followed the same way** at `/series/wanted/live`, where the poller names every row of the page under its show, since only those can be drawn again. A row whose episode is no longer wanted stays in its place and says what it is now; the counts are of what is wanted, and the next load leaves the row out.
- **A Search waits for its search.** A Search answers with its own button, busy (`Searching…`) while its row of the queue waits. With no indexer on it is refused with 409, "No indexer is on.". When the poller finds the watcher has finished the row, it draws the button again with every row the search touched, and says what it came to, in episodes: `Season 1: 6 episodes grabbed`, `S01E02 Pilot: grabbed`, `S01E02 Pilot: nothing found`, `The Office: nothing new`. Searches that end together are one notice. One that no indexer answered is an error, which stays until it is closed. A page opened while a search waits shows it busy. A row that is gone ends the wait with nothing to say.
- **A path names its show.** An episode or a season that is not the show's is a 404, and nothing is changed, and so is a Search of an episode that has none. Remove asks first (`Its files stay.`) and goes to the list. Removing a show that is gone is the same as removing it.
- **A row has one height** whatever its episode is (`.episodes`), so that nothing under it moves when a search ends or a file lands; only a reason that needs a second line makes it taller. Its columns are fixed, and the toggle and the Search of a season's heading stand over those of its rows. A toggle is its box alone. While the show is not watched the ticks of its seasons and episodes are faint: they say what is wanted once it is. An air date (`<time data-day>`) says its day, with the time in its title, and beside it only today and tomorrow. How much of what aired is here is a number and a fuse (`.had`).
- **On a phone** a row is the title over its facts, at most 96 px with a title of one line, with every control at least 44 px each way, and the first row of each list starts within 300 px of the top.
- **The words of a failure** are those the service has: TVmaze's through `TvmazeError::plain`, the service's own otherwise. `url_base` cannot be `series` any more (`RESERVED_URL_BASES`).

### Tests

- `tests/series_store.rs`: the tables on a real store with no TVmaze: the monitor of an add, one row for a show, folders in any case, every case of a refresh (new, changed, dropped, kept with a file, a new TVmaze id, swapped numbers, a number taken from a dropped episode), the counts, the grabs and their one settling, blocks, the queue of searches, and the removal of every row of a show and no other.
- `tests/series_add.rs`, `series_refresh.rs`, `series_state.rs`, `series_category.rs`: the service against the real fake TVmaze (`fusenet_testserver::TvmazeServer`) and a manual clock: the search and its encoding, adds of each monitor, the category and the library it gives, 404, 429, 500, a dead port, a malformed and an oversize answer, a redirect, a changed `metadata_url` taking effect at once, `refresh_due` by the twelve hours, the three a call, the fifteen minutes and a TVmaze that is down, the list, the detail, `hunt`, monitoring and searching each target, the removal, and the choice of the series category and its refusals. `tests/series_kit/` is the rig.
- `tests/series_watch.rs` and `tests/series_import.rs` (rig: `tests/series_watch_kit/`): the whole loop on real parts. The rig is `AppState` on a real store, settings, dispatcher and engine, with the indexer client on a clock the test moves, a fake TVmaze, a fake Newznab indexer and an NNTP test server, and a stepped watcher. `series_watch` holds what is searched for and grabbed: the wanted aired episode and not an unaired, an unmonitored or a had one, the best picture then source, a show's one resolution, a season pack and its refusal, the feed's interval, a release of another show, two shows and one release, a search that waits for an indexer, the 20 asks a step and a show that changed at TVmaze. `series_import` holds what a job's end does: a video at its exact library path from the job published in `.fusenet` (a library at a full path, and one below `complete_dir` that the first job makes), a pack and its sample, a failed job's block and the next release, a deleted job, an import that ran again after the move or after the copy, a file in the way, a removed show, a job with no video, a library at a full path that is not there (nothing grabbed), one that cannot be written or that goes away.
- `tests/series_numbering.rs`: daily shows and anime on the same rig, from a search and from the feed: what the indexer is asked, the names that are left alone, batches, a day of two episodes, a choice made by hand while a release is fetched, and what TVmaze takes back.
- `tests/series_titles.rs`: the other titles on the same rig: a TVmaze that gives none, what a refresh keeps, what a search costs an indexer, the feed for each numbering, Replace, and a title that two shows have, that is short, or that is a season's.
- `tests/series_upgrades.rs`: upgrades and Replace on the same rig, with the bytes of the old file and the new one read after each: what a person does to a file meanwhile, packs, files of two episodes, names that are taken, a library that takes no file, a week of `replaced/`, clocks, and Replace pressed twice, during a download, called off and failing. `tests/series_crash_points.rs` (`--features crash-points`) kills a process between each two of its steps, across filesystems too, and `collect/replaced/tests.rs` has every file that is not to be moved.
- `tests/movies_upgrades.rs` and `tests/movies_crash_points.rs`: the same for a movie, with a file of a person's that was in the way of the first import, and two watchers that retire at once.
- `tests/series_picked.rs` and `tests/movies_picked.rs`: a grab on the Search page beside a file that was found and in the place of one that was placed, by their bytes: a pack that holds both, a file of two episodes, a second grab, a file that came during the download, Replace and Keep, a retry and a change of category. The crash-point tests have it between each two steps.
- The `series.sh` journey (`.claude/skills/verify/features/series.md`) runs the real binary against the fake TVmaze, the fake indexer and the NNTP test server: it adds a show from Add with nothing set first, through the pages' own requests, waits for the episode's file in the library (byte for byte the posted file), checks the show page and the rows of the grab, and checks that the episode that has not aired was never asked for.
- Unit tests in `series/import/tests.rs` (the name of a file and how long it may be, the match of videos to episodes, what an earlier import left) and `collect/files/tests.rs` (the sample rule, the listing, `place`, the copy, the removal of a folder), `series/hunt.rs` (what a search comes to, the request it makes, the feed's) and `series/watch.rs`.
- `tests/outbound*.rs`: the metadata purpose's opt-in, redirects and cap. Unit tests in `domain/series.rs` (the table of `episode_state`), `series/model.rs`, `series/add.rs` (the folder) and `store/migrate.rs` (the keys and checks of the six tables).

## Notifications

Settings, Notifications sends messages through Pushover, generic webhooks, Discord and Telegram. Each destination chooses its events. Plex refreshes one library when a new episode or movie is filed. Configure one destination per section and select the matching media type. A test reads the section without triggering a refresh.

A generic webhook receives an HTTP POST with JSON fields `kind`, `title`, `body`, `link` and `timestamp` (Unix seconds). The link is null unless `[web] public_url` is set. Discord disables mentions and Telegram sends plain text. Webhooks and Discord require an explicit opt-in for private addresses. The [settings reference](../fusenet-config/README.md) lists each service's credentials and how to load them from the environment or a file.

[`docs/features/plan.md`](../../docs/features/plan.md#notifications) is the plan. An *event* says what happened, a *rule* is the kinds a `[[notify]]` lists, and a *transport* reaches the phone. None of the three knows another.

| Module | Owns |
| --- | --- |
| `domain/notice.rs` | `Event`: what happened, as data, with its kind, its topic, how two of one topic join, and what a message says (`Told`). A new event is a variant here, and the compiler asks for the rest |
| `store/notices.rs` | The outbox of migration 014. An event is written in the commit that made it happen, and a try is counted before the send |
| `notify/window.rs` | `judge`: when a topic is told of, and whether it is news. Pure |
| `notify/health.rs` | What no commit tells of, read every 30 seconds: a news server or an indexer that stops or works again, a full disk, refused settings, an app out of step |
| `notify/mod.rs` | `Notify`, the task: events to messages by the rules, and each message out, five times at most |
| `notify/transport.rs` | `Transport`, one variant for each service, and the HTTP client shared by each destination |
| `notify_edit.rs`, `http/ui/settings/notifications.rs` | What Settings, Notifications may change in the file, and the page |

What a message holds:

- **Names are hostile.** `Told::new` is the one way to make a message. It puts each line on one line and takes out control characters, marks that turn the direction of text and characters with no width. A listed name is cut to 140 characters, so that five of them leave room for "and 35 more".
- **A service counts for itself.** Pushover takes 250 characters of title, 1,024 of message and 512 of link, and counts characters, not bytes. A text is cut with `…`. A link that is too long is left out.
- **No key.** The title and the body go through the redactor of the log. The notification clients omit sensitive URLs and request bodies from logs and refuse redirects. Archive passwords are stripped from release names before storage and again when reading older messages. An action links to an authenticated page under `[web] public_url` using a fixed path and validated IDs. Opening it never approves a retry or changes files.

What is sent again, and what is not:

- Webhook, Discord, Telegram and Plex retry a timeout, HTTP 429 or a server error. Other refusals, including redirects, end the delivery.
- Pushover gives up a 4xx at once, a used-up month (429) included: Pushover blocks an address that repeats them. A 5xx, no answer, and an answer that is not Pushover's are tried again after 1 minute, 5, 30 and 2 hours.
- A destination that does not answer is left until the next step. The others are not kept waiting, and its other messages spend no try.
- A destination with `unresolved_only = true` waits another five minutes for failures. The deadline is stored in the outbox. Each attempt checks pending failures and no-video holds again. Discarding a stale message leaves the previous transport status alone.
- The sender checks the selected events again before delivery. Turning a destination off or withdrawing an event cancels queued messages. Delivery holds survive restarts and spend no attempts. Unsent messages expire after one day, extended to three days for a schedule or recent snooze.
- [Delivery times](../../docs/library-and-automation.md#delivery-times) share the time zone of bandwidth windows, backups and library checks. UTC is the default. The automation plan stores the zone name in SQLite. The live policy shares the parsed TZif rules with all four tasks. A daily digest claims at most 100 eligible messages per transaction. First attempts wait for the most recent cutoff. Retries keep their normal delays. Quiet hours and snoozes apply to both. The sender rechecks held disk, engine, app and library alerts. It sends a changed library summary once and skips any older pending version.
- Before publishing a settings change, the config writer records the last existing event ID for each new subscription. A mixed batch joins only later events for that recipient. Unchanged subscriptions keep their original boundary over edits and restarts.
- A queued message records a SHA-256 fingerprint of its transport, address and resolved credentials. The sender checks that identity after reload, after restart and before delivery. A pending row from before this migration has no recipient fingerprint and is discarded. Completed delivery history is unchanged.
- A message that was given up shows on the destination's row and under Needs attention, until one arrives, a row's Test arrives, or the destination is changed.

What counts as stopped:

- A news server is probed at each look for the first two minutes of a stop, so that one that is back within them is known to be, and is no message.
- An indexer is asked seldom, so one failed request is no stop. A refused key is, and so are failures two minutes or more apart with no good answer between them.
- A service that flaps is told of less and less: after it was said to work, the next stop waits an hour, then two, four and so on up to a day, by the stops that were told of in a week. A stop that lasts six hours is told of whatever came before.
- A service said to have stopped is said so again after a week: one that was taken out of the settings meanwhile never said that it works.

### A second service

These files know the names of notification services. `tests/notify_seam.rs` fails when another file does, or when this list is out of date. Whatever writes an event, the rules, the outbox and the windows stay as they are.

| File | What a service adds | Who asks for it |
| --- | --- | --- |
| `crates/fusenet-config/src/settings.rs` | A variant of `TransportKind`, and one of `Transport` with the service's settings and its arm of `secrets`, which gives the redactor and the snapshot its keys | You start here. The compiler then asks for each `match` below |
| `crates/fusenet-config/src/raw.rs` | The keys of `[[notify]]` the service has, and the arm that checks them | The compiler, for the arm |
| `crates/fusenet-config/src/lib.rs` | The export of its settings | The compiler |
| `crates/fusenet-server/src/notify/webhook.rs` | JSON payload | The outbox |
| `crates/fusenet-server/src/notify/discord.rs` | [Discord webhook](https://docs.discord.com/developers/resources/webhook) | The outbox |
| `crates/fusenet-server/src/notify/telegram.rs` | [Telegram sendMessage](https://core.telegram.org/bots/api#sendmessage) | The outbox |
| `crates/fusenet-server/src/notify/plex.rs` | [Plex section refresh](https://developer.plex.tv/pms/) | The outbox |
| `crates/fusenet-testserver/src/notification.rs` | A loopback receiver with faults and request capture | Delivery and UI tests |
| `crates/fusenet-server/src/notify/pushover.rs` | A file like this one: `send`, `check`, its limits, and which answers are `Refused` and which `Later` | `tests/notify_seam.rs` |
| `crates/fusenet-server/src/notify/mod.rs` | `pub mod` of the file | The compiler |
| `crates/fusenet-server/src/notify/transport.rs` | A variant of `Transport`, and its arm in `of`, `of_form`, `send` and `check` | The compiler |
| `crates/fusenet-server/src/notify_edit.rs` | A variant of `Service`, the fields of its form, and the arm that writes them | The compiler |
| `crates/fusenet-server/src/http/ui/settings/notifications.rs` | The fields of its form (`Values`), its button that adds one, and its facts in a row | The compiler for `Values::of` and `facts`, `serve_ui_notifications.rs` for the button |
| `crates/fusenet-testserver/src/pushover.rs` | A fake of the service, a real HTTP server with faults | Nobody: a transport without one cannot be tested |
| `crates/fusenet-testserver/src/lib.rs` | The export of the fake | The compiler |

### Tests

- `tests/notify.rs`: the outbox, and the loop from an imported pack to one message.
- `tests/notify_send.rs`: every refusal, a 5xx, a lost answer, a stop in the middle of a send, a destination that is down beside one that is not, one that is turned on after a week, and hostile names.
- `tests/notify_health.rs`: a stop of a minute and of three, a server that flaps for an hour and for a month, a restart, an indexer, a full disk and an app.
- `tests/notify_seam.rs`: the list above.
- `fusenet-cli`'s `tests/serve_ui_notifications.rs` and `serve_ui_notifications_browser.rs`: the page. The journey is `notifications.sh`.

No test and no journey reaches Pushover: `tests/notify_kit/` always gives `[pushover] url` the address of its fake.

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
  Moving --> Running: begin_running (the job has a script)
  Running --> Completed: complete (exit 0, or the script did not start)
  Running --> Failed: fail (another end, or a restart found it)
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

`Moving` and `Running` are `Active` with a server step. `Failed`, `Completed` and `Archived` are `Finished` with an outcome, and `Archived` is a flag.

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
- **The server step has its input.** `PostStep::Moving(PostInput)` and `PostStep::Running { input, started }`: the column pair `post_step` and `post_input` is one value, so a step with no input cannot be written, and `script_started` is set exactly when the step is `Running`, which needs the job to have a script.
- **A job's script** is `JobRow::script`, a `ScriptName` or none, and what its run left is `Report::script` (`script_line` and `script_log`, both or neither, and only with a report). Migration 3 adds `script_log`.
- **A finished job has a report.** `Outcome::Completed` holds a `Report` of times, bytes fetched and the stage log, and `Outcome::Failed` an `Option<Report>`, because history shows them. All four columns are there or none are. The server writes one for every failure it ends (`Report::failed`: the source and the reason), and the parser still takes a failed row with none.
- **A label** is `JobRow::label`, `ALTERNATIVE` or `DUPLICATE`, set once when `no_dupes` finds a duplicate and kept through every move. The queue shows it first among a slot's `labels`; a retry has none. The `label` column was in the first migration.
- **Archive** is `JobRow::archived`, set only on a finished job. The default history view hides archived rows, and `archive=1` shows only them.
- **A grabbing job pauses, prioritises and fails** like any other, and keeps its place in the queue.
- **The release link** is read (`JobRow::release`) and kept by a retry. It is written by `Adder::file` when the bytes of an upload are those of a release an app downloaded through a link of ours, and by `Adder::grabbed` for a release grabbed at `/api/v1/search`.
- **What the table does not enforce.** The parser refuses 17 shapes the table's `CHECK`s refuse and 61 they accept, among them a target on a grabbing job, a hold with the wrong facts, a server step with no input, a running script with no script or no start, and a link with no key it was added with (`ALTER TABLE` cannot add a `CHECK` that reads another column). `shapes.rs` lists all 78 and the tests of the domain and the store hold both to them. One `CHECK` is weaker than the plan: `journal_untrusted = 0 OR outcome = 'failed'` is unknown, so true, for a job with no outcome. The parser refuses that job.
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

`add_job`, `fetched` and `retarget` ask for a folder and get the first free one, `name`, `name.1`, `name.2`, picked by `store/target.rs` on the writer thread inside the savepoint of the command. A folder is taken when a row of any stage, archived history included, has the same `output_dir` and `folder` without regard to case (the job's own row excepted), or when `output_dir/folder` exists on the disk. `output_dir` is `complete_dir` joined with the category's `dir`, so a category whose `dir` is a full path publishes there (`Path::join` of a full path is that path), whichever filesystem it is on: the engine hard-links when it can and copies when it cannot. It is resolved when the job is added, so a category changed later does not move a job that is queued or running. The base is cut so that base and number fit `fusenet::MAX_FOLDER_BYTES`, which keeps the number out of the engine's own cut. Only the writer writes `job`, and it runs one command at a time, so two adds that want one name cannot both get it.

### Entry points

| Item | Role |
| --- | --- |
| `DataDirLock::acquire(dir)` | The first step of `run`. An exclusive `flock` on `<dir>/fusenet.lock` (creating `dir` at 0700), with this process's pid written in. A second opener gets `LockError::Held`, whose message names the holder's pid. The holder then keeps a shared `flock` on `<dir>/fusenet.running`, which it waits for while a `lock_holder` holds it |
| `lock_holder(dir)` | Whether a server runs on `dir`, and the address it recorded: an exclusive `flock` on `fusenet.running` for a moment, granted when no server holds its shared one. It never touches the lock of `fusenet.lock`, so a server that starts while `fusenet auth` looks is not refused |
| `record_listen(dir, address)`, `recorded_listen(dir)` | The server writes the address it bound after its pid, once its listener is up. A reader gets it only while the pid on the first line is alive, and none from a file that is cut or garbled. A new holder rewrites the file with its pid alone |
| `Store::open(lock)`, `open_with(lock, config)` | Opens and migrates the database, sweeps `nzb/tmp/`, starts the writer thread, which keeps the lock until it stops. `config` is the settings file a migration keeps a copy of. Blocking: call it at startup |
| `Store::stage(bytes)` | Writes a decompressed, validated NZB to `nzb/tmp/` and syncs it. Returns a `StagedNzb` that knows its content id (`JobId`). Dropping one that was never added deletes the file |
| `Store::add_job(NewJob)` | The writer publishes the file, syncs `nzb/`, looks for a job the new one duplicates and applies `NewJob::dupes` ([`no_dupes`](#duplicates)), picks the job's folder, commits the row, then answers with `Added`: `Queued` or `Failed` with the `Target` the job got, or `Discarded`, which wrote no row. A taken id is `StoreError::DuplicateNzoId`: make a new `NzoId` and add again |
| `Store::job(&NzoId)`, `Store::queue(start, limit)`, `Store::queue_index(&NzoId)` | A job, the jobs that are not finished in dispatch order (priority, then position, then the order added), as `JobRow`, and how many of them run before one job |
| `Store::jobs_in(&[PhaseKind])` | The jobs in any of those stages, in dispatch order. Restart reconciliation reads the grabbing, active, waiting and held rows with it |
| `Store::history(HistoryQuery)` | A `HistoryPage`: finished jobs newest first, with `start`, `limit`, `search` (a case-insensitive substring of the name, ASCII), `categories`, `nzo_ids`, `failed_only` and `archived`, how many rows match in all, and every active job, read in the same transaction so that a job that finishes during the read is in one or the other. A `limit` of 0 or over `HISTORY_LIMIT` (1,000) is 1,000 |
| `Store::history_counter()` | SABnzbd's `last_history_update`. Every move that adds a row to history, takes one out or changes one counts, in the transaction of the move. The counts that a page, a bulk act or a scrape takes of the finished jobs are kept in memory until it moves (`history::Kept`) |
| `Store::add_grab(NewGrab)` | An `addurl` job, grabbing, with its real URL, the key it came with, and the copy of the URL with its key values blanked |
| `Store::fetched(&id, Fetch)`, `fetch_again(&id, next_try)` | A grabbing job's NZB arrived: the writer publishes the file like an add and the row becomes waiting, with the NZB's name, the password that name carried, sizes and target, which it answers, judged by `no_dupes` as an add is. Or a try failed: count it and set the next |
| `Store::submit(&id, now)`, `suspend(&id, bytes_done)`, `hold(&id, Hold, Progress)`, `release(&id)`, `release_holds(HoldKind)`, `record_progress(&id, Progress)` | Waiting to active (not while the job is paused, `first_submit` once); active, not in its server step, back to waiting with the bytes the engine had written, its strikes, its place and its pause kept; a cause stops the job, which keeps its bytes and strikes; held back to waiting in the same place, one job or every job held for a cause; bytes and strikes with no change of stage |
| `Store::begin_moving(&id, PostInput)`, `complete(&id, Completion)`, `fail(&id, Failure)` | The engine finished: store the server step and its input; then the outcome. A job that has not finished fails from any stage, and keeps its NZB and target, or its URL if it was fetching |
| `Store::retarget(&id, Target)` | A queued job's folder, until the engine has a work directory for it. Answers the folder it got. Asking again for the job's own folder keeps it, so after `OutputExists` the same call takes the next number |
| `Store::retry(&old, new, now, password)` | One transaction: the new job (last in the queue, the same NZB and target, or fetching again, with a `password` that is not empty first in its list) and the old row gone. A taken `new` is `DuplicateNzoId` and the old row stays. [`Retrier`](docs/sabnzbd-tier2.md#the-reads-and-the-history-side) is its caller |
| `Store::set_paused(&id, bool)`, `set_priority(&id, Priority)`, `move_job(&id, Place)` | One job's pause. A priority, which puts a job that changes first among `Force` and last among the rest, and says how many jobs run before it. First or last within its priority |
| `Store::delete_queued(&[NzoId])`, `delete_history(&[NzoId], Removal)` | Delete or archive. Each gives back the rows it removed as `Removed`, with whether another row has the same target (any stage, archived included, the folder without regard to case) or publishes inside its folder, and whether another unfinished row has the same NZB. Removing folders and work directories is the caller's. An id that is not there, or not in that list, is skipped |
| `Store::distrust_journals()` | The power-loss rule's mark: every failed job that has an NZB gets `journal_untrusted`. Says how many it marked, so a rerun says 0 |
| `Store::pause_state()`, `pause_user(until)`, `resume_user()`, `set_disk_pause(bool)` | The global pause in `meta`, each change read and written inside the writer's transaction |
| `Store::meta(key)`, `Store::set_meta(key, value)` | The `meta` table, by `MetaKey` (`LinkSecret`, `BootId`, `CleanExit`, `CategoriesSeeded`, `SetupTokenHash`, `CredentialsDigest`, and the rest of the plan's keys). The doc of `MetaKey` says each value's format |
| `Store::delete_meta(key)` | Removes a `meta` key |
| `Store::week(now, since, until)`, `calendar(from, to)` | What Home lists of the shows and movies, and what is in the calendar feed |
| `Store::add_server_days(Vec<DayCount>)`, `server_days()`, `server_sums(Calendar)` | `server_day`: each run's share of the bytes and articles a server sent is added to its row for the UTC day (never compared with it), every row oldest day first, and the four sums of the history header in one read |
| `Store::retain_history(HistoryRetention, now)` | The writer deletes the finished jobs the setting lets go of, archived ones included, oldest first, and gives each back as a `Removed` |
| `Store::old_partials(contents, before)`, `lose_partials(content, dir, before)`, `keep_partials(ids, dir)` | Which of the engine's job directories only old failures have, the write that takes one off its rows before the engine discards it, and its undoing when the engine does not |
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
| Engine finishes | `begin_moving` with the input, then `Engine::acknowledge`, the renames and the permissions, then `complete` |
| A stop with a cause | `hold` with the bytes fetched and the strikes, or `record_progress` for a resubmit with a strike |
| Suspend | `suspend` with the bytes fetched, and only after it returns, `JobControl::suspend` (the crash point `after_suspend_commit` is between them). The end of the job as `Suspended` writes nothing |
| Retry | `Engine::discard` first if the old row's `journal_untrusted` is set, then `retry` |
| Delete with files | `delete_queued` or `delete_history`, then the folder or `Engine::discard` as `Removed` allows. The row goes first, so a crash leaves a folder and no row that points at nothing |
| Power loss | The new `boot_id` and the recovery marker are stored together. The marker stays until the dispatcher discards unfinished downloads, resets their progress and strikes, and marks failed jobs' journals untrusted. |

Startup order, as the plan has it: lock, `Store::open` (creates the database at 0600, WAL, `synchronous=FULL`, `foreign_keys=ON`, `cache_size=-512`, `journal_size_limit` 4 MiB so that the log of a large commit goes back to its usual size, runs the migrations, sweeps `nzb/tmp/`), the keys the settings lack, then the rest. The keys come after the store, so that a migration has kept the settings as they were: an older version refuses a key it does not know.

### On disk

| Path | Mode | Written by |
| --- | --- | --- |
| `<data_dir>/fusenet.lock`, `<data_dir>/fusenet.running` | 0600 | `DataDirLock` |
| `fusenet.db`, `fusenet.db-wal`, `fusenet.db-shm` | 0600 | the writer's connection. The database is created empty at 0600 first, because SQLite gives the other two its mode |
| `nzb/`, `nzb/tmp/` | 0700 | `Store::open` refuses a linked `nzb/` before sweeping temporary files |
| `nzb/tmp/<random>` | 0600 | `Store::stage`; swept at every open |
| `nzb/<content hex>.nzb` | 0600 | The writer replaces the file with each staged copy. Reads check the size limit and the content hash before using it. |
| `backups/fusenet-v<N>-<epoch>.db`, with `.config.toml` and `.secrets.toml` beside it | 0600, in a 0700 directory | the migration runner: `VACUUM INTO` a file created empty first, called `unfinished` until it is whole, synced, before a migration changes a database that holds data, and the settings files as they are then. [Going back](../../README.md#going-back-to-an-older-version) uses them |
| `backups/fusenet-<version>-<UTC>/` | 0700, files 0600 | Scheduled and API backups save `fusenet.db`, queued inputs under `nzb/`, optional `secrets.toml`, `SHA256SUMS` and finally `config.toml`. See [restore a backup](../../docs/library-and-automation.md#restore-a-backup). |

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

- SABnzbd's Tier 3 (M11): `pause_pp` and `resume_pp`. `output=xml` is built ([`docs/sabnzbd-tier3.md`](docs/sabnzbd-tier3.md#output-as-xml)), and so are the keys, `test_server`, `create_backup` and the modes that answer empty ([`docs/sabnzbd-tier3.md`](docs/sabnzbd-tier3.md#keys-server-tests-backups-and-the-modes-that-answer-empty)), the stop, the log and the folders of the machine ([`docs/sabnzbd-tier3.md`](docs/sabnzbd-tier3.md#the-stop-the-log-and-the-folders-of-the-machine)). Nothing sends a notification, runs an RSS feed or applies a sorter, and a `test_*` mode says so in 4.5.4's words.
- The deletion of an NZB file the moment its job is gone: the hourly prune of [the indexer client](#the-indexer-client) removes it within a day, and the file of a link whose job was deleted in the meantime goes the same way.
- S4 ran on NVMe only. Run it again on a spinning disk or a NAS share before the add path is called done ([S4](../../docs/web-server/spikes.md#s4-store)).

## The dispatcher

One task decides what the engine runs. It is the only caller of `Engine::submit`, and the only sender of `pause`, `resume` and `cancel` to a job. Handlers send it commands and wake it, and it answers after the change is in the store. The rule it follows is pure and sits in [`domain/dispatch.rs`](src/domain/dispatch.rs): one `match` branch for each row of HP1's "From M4" column (which replaced the M3 column, so the serial rule is gone, not a mode), HP1's `SubmitError` table and HP20's outcome table.

```mermaid
flowchart TB
  h["handlers: wake(), pause_job, pause_all, delete_queued, delete_history"] --> d
  slot["engine slot"] --> d
  d["Dispatcher task: read rows and pause, ask the rule, act"] -->|"store.submit, then Engine::submit"| f["follower task per job: wait(), events(), progress()"]
  f -->|"Ok: begin_moving, acknowledge, renames, complete"| st[("store")]
  f -->|"Err: Followed::Ended"| d
  d -->|"suspend: commit waiting, then JobControl::suspend"| f
  d -->|"hold, record_progress, fail"| st
  d -->|"check_article, one at a time"| p["probe task"]
  p --> d
  f --> b["Board: live snapshot, 1 Hz broadcast"]
```

Every pass reads the rows and the pause from the store and decides again, so a pass is safe to run as often as an event asks, and a restart is the same pass: an active row that nothing in this process runs is submitted again (the engine resumes from its journal), or finished from its stored input when it is in its server step. A pass that gives a row an engine job reads the world again, so a user's pause that was committed and not yet honoured (a crash between) suspends the job the start gave back.

Since M13 the engine downloads the next job while it post-processes the last ([the gate](../fusenet/README.md#how-it-works)), so several rows can be active: at most one downloads, and the others are past their download (waiting for the engine's post gate, verifying, repairing, extracting, fetching recovery volumes, or in their server step). The dispatcher follows each, and submits the head as soon as no row downloads. A restart that finds several active rows gives them engine jobs in the order of the least left to fetch, and the engine hands out its download slot in the order jobs are submitted, so a job that only needs its recovery volumes is not queued behind another job's whole download. The live board then holds a download stage and a post stage at once, its speed is the sum of the jobs', and `ppslots` counts the jobs in post-processing whatever downloads beside them.

What the rule reads of the engine's job is its own `Progress` (`first_pass`, the bytes and the speed) and how long ago this process submitted it. HP1's table, from M4:

| Event | The dispatcher |
| --- | --- |
| No job downloads (none is active, or each active job is past its download), an engine, no row held for `servers` | Submits the head. Under the global pause only a `Force` job is a head |
| The user pauses an active job | In its first pass: commits waiting and paused with the bytes, suspends, submits the next head. Past it: commits the flag, and the job runs on to history |
| A strictly higher priority waits | Suspends the job that downloads once it has run 30 s and has more than 60 s left, in its first pass; until then the pass says when to look again (at the 30 s mark, then every 5 s) |
| A `Force` job waits under the global pause | Suspends the job that downloads, in its first pass, at once, with no timing rule |
| The active job is verifying, repairing, extracting, fetching recovery volumes or publishing | Never suspends it |
| `wait()` ends `Suspended` | Writes nothing: the row was committed first |

| Item | Role |
| --- | --- |
| `Dispatcher::start(Inputs { store, engine: EngineSlot, rules, timing, status: ServerStatus })` | Runs the power-loss rule if it is owed and an engine exists, fails queued jobs whose NZB file is gone, logs the orphans, and starts the task. Returns the handle. A grabbing row is not its to touch: the fetcher reads `Store::jobs_in(&[PhaseKind::Grabbing])` itself |
| `wake()` | After an add, a fetched NZB, a priority or a position. Cheap, and many calls make one pass |
| `pause_job(&id)`, `resume_job(&id)` | The store's `set_paused`, then a pass. The active job in its first download pass is suspended: its row is waiting and paused, and the next job is submitted, before the call answers. Past its first pass the job is not stopped, and the pause is only the flag. Resuming a suspended job makes it a candidate again, and the flag of a job that kept the slot is cleared |
| `pause_all(until)`, `resume_all()` | The store's global pause (`until` is `pause_int`), and the engine's job paused in place with it, unless it is `Force`. A timed pause ends by itself. Under the pause only a `Force` job is submitted, and one that waits suspends a job that is in its first pass |
| `delete_queued(ids, Files)` | A job that is not finished: waiting and held rows (a suspended job is one) go with their work directory (`Files::Delete`) or leave it as an orphan; the active one is cancelled, and when its follower ends its row goes, and its folder if it finished anyway; the answer waits for that, the dispatcher's task does not. A row in its server step is left to `delete_history` |
| `delete_history(ids, Removal, Files)` | A finished row is deleted or archived, with `Files::Delete` the folder a job published to, completed or failed in its server step (only from inside `complete_dir` or a category's full path as the settings have it now, never a category's folder or one that holds it, and not when another row names it or publishes inside it), and the engine's discard of a failed job's work directory (not when another job has its NZB), never a removal of it by path. A row in its server step is waited for, script included, and one the engine is verifying, repairing or unpacking is cancelled; the answer waits for the run to end, and the dispatcher's task goes on with other commands and the queue meanwhile (`dispatch/owed.rs`). That wait is in memory only. A stop of the server waits 5 s for followers and scripts, so a delete that waits for a script that runs longer is dropped: the next start fails the job as a script cut short, and it is back in history with its published folder kept, even when `Files::Delete` was asked |
| `orphans()` | The engine's work directories that no job has, for `/native/v1/orphans` and `fullstatus`. They are logged at start and never deleted by the server of its own accord |
| `discard_orphans(ids)`, `orphan_nzb(id)` | `status` `delete_orphan` and `delete_all_orphan` discard the ids that are orphans, in the one task that submits jobs, and say which went, which were no orphan and which the engine refused. `add_orphan` asks for the path of the NZB of an orphan, and `Adder::stored` makes a job of it ([the orphans](docs/sabnzbd-tier3.md#the-orphans)) |
| `unblock_servers()` | `unblock_server`: a queue held for the servers is probed at the next pass, a server that refused the login included, and the delays start again. Says whether one was held |
| `cancel_post(ids)` | `cancel_pp`: the engine's job in verify, repair or unpack is suspended and ends as failed `cancelled` with its work directory kept, answered when its follower ends and not waited for in the dispatcher's task; a job in the server step is said so; any other is no job in post-processing |
| `clean_failed(ids)` | The work directories of failed rows that stay in the archive, for a bulk delete with `del_files` |
| `delete_history_bulk(store, dispatcher, bulk)` | The bulk words of a history delete, a page of 500 rows at a command ([the bulk deletes](docs/sabnzbd-tier3.md#the-bulk-deletes)) |
| `board()` | The live snapshot: `view()` is the speed, the engine's job with its stage and bytes, and the holds; `subscribe()` gets a new view at most every second and only after a change |
| `stop()`, `stopped()` | `stop` before `Engine::shutdown`: nothing more is submitted or held. `stopped` after: the followers have committed what finished. A job that ends `Interrupted` stays `active` |
| `begin_run(&store, boot_id)` | The start of a run, which `serve::run` calls first: stores `clean_exit = 0` and the boot id, and the power-loss marker when the machine rebooted after an unclean stop |

`follow.rs` owns each job's `wait()`, reads its events (a server in trouble becomes one `warning` row for each server and kind in a run) and samples its progress into the `Board`. The dispatcher takes a job off the board only after the store has what came of its run, so a job the engine fails while it verifies stays in history from that stage to `Failed`. `post.rs` is the server step: it commits `post_step` and `post_input`, acknowledges the engine, makes the renames, and only then commits `Completed`. [Deobfuscation and permissions](#the-server-step-and-the-numbers-m5) are in `post.rs`.

### What an end or a refusal does

| What happened | The row |
| --- | --- |
| `wait()` is `Ok` | The server step, then `Completed` |
| `Suspended` | Nothing. The dispatcher committed the row as waiting before it asked the engine to suspend, and the next pass submits the head |
| `AllServersFailed` | Held for `servers`. Probed after 30 s, 1, 2, 5 and 10 minutes, then every 10, by `check_article` on the first segment of the largest file of the first held job. A server that answers, with a body or a `430`, releases every `servers` hold. A probe asks the servers `ServerStatus` has not seen refuse the login (`usable`) and writes there what each login came to. When every server has refused, nothing is probed, and a job is held for the servers before it is submitted, with no strike; a refusal that ends (`ServerStatus::returned`) probes at once, and `unblock_server` asks the refused servers too |
| `ServersFailed` | Probe at once, with the job still `active`. No answer: held for `servers`. An answer: submit again with a strike |
| `DiskFull`, or `Io` with `ENOSPC` | Held for `disk` with the bytes left and the file's directory. Released when that disk has the room beside what the engine's running jobs are promised there (`Engine::promised_at`), and `download_free` on top, looked at on every pass and every 5 s |
| `Io` with `EIO`, `SubmitError::Io` | Held as `busy` with a strike and a warning, tried again after 30 s |
| `SubmitError::AlreadyRunning`, `WorkDirInUse` | Held as `busy`, no strike, tried again after 30 s |
| `SubmitError::DiskFull` | Held for `disk` with the job's own need (the refusal names the running jobs' promises apart, because they change as those jobs write and end), and the next head that fits is dispatched |
| `SubmitError::OutputExists` | With no work directory for the NZB: the next free folder number is committed and the job submitted again. With one: failed, "output folder occupied" |
| `Interrupted`, `SubmitError::EngineShutDown` | Nothing. The row stays `active` for the next start |
| anything else | Failed with the error's kind and text |

A strike is an end with no new bytes since the last: one, two, and the third fails the job with what the cause says (the verdict's kind and text for `ServersFailed`, SABnzbd's disk text for a disk). An end with new bytes starts the count again at that end, so a job that makes progress through a flapping server is never failed. Nothing writes a failed row while a hold lasts.

### The start of a run

1. `begin_run` runs before the settings build the engine. It writes `clean_exit = 0`, the new boot id and, after a reboot that followed an unclean stop, the `power_loss` marker in `meta` in one commit, so no crash leaves the new boot id without the marker, nor `clean_exit = 0` with the old boot id.
2. When the marker is set, `Dispatcher::start` runs recovery before dispatching jobs. If the engine arrives later, its first pass runs recovery. It discards the work directories of waiting, held and active downloads, resets their progress and strikes, and marks failed jobs' journals untrusted. Jobs already in a server step keep their files. If a discard fails, startup reports the error or the running dispatcher retries. The marker stays in place so the next attempt repeats recovery before any download resumes.
3. Queued jobs whose NZB file is gone are failed `nzb_lost`. Work directories that no row has are logged and listed by `orphans()`.
4. The first pass: the active row is submitted again, or, when it is in its `Moving` step, `post::Step::resume` runs from its stored input, or, when it is in its `Running` step, the job is failed and its script is not run again ([scripts](#scripts-m11)). Each rename is skipped when its source is gone and its target there, a source and a target that both exist fail the job rather than replace a file, and a missing file fails it.

The crash points are `after_first_submit_commit`, `after_wait_ok`, `after_post_step_commit`, `after_acknowledge`, `mid_rename`, `before_outcome_commit`, `mid_script`, `after_complete_commit`, `after_suspend_commit`, `mid_delete`, `mid_power_loss` and `mid_begin_run`; the engine's `mid_post` and `mid_publish` are reached in the same process.

### Decisions the plan left open

- **A stop with no new bytes counts from the first end.** The plan's e2e says two resubmits and then Failed, so the third end fails the job, whether or not the first one fetched something. New bytes start the count at 1.
- **A servers hold costs a strike**, as any other end does. A night of failing probes costs nothing, because no job ends meanwhile.
- **Orphans are listed and kept**, as the plan's restart sequence says, not discarded by the server of its own accord. They are discarded or made jobs again only when the full key's `status` actions name them ([the orphans](docs/sabnzbd-tier3.md#the-orphans)).
- **The power-loss marker** (`MetaKey::PowerLoss`) lets the rule wait for an engine that does not exist yet and survive a crash in the middle. A job in its server step is left out of it.
- **No final sync.** The `Moving` step does not sync the published files or their folders before `Completed`, as `fusenet download` does not; the operator chose speed over a final sync on 2026-12-06. A power loss can take files that history already says are Completed, as it can for the CLI's output.
- **A queue delete of the active job removes its work directory** with or without `del_files`, because the engine's `cancel()` does. A job that was suspended is waiting, so `del_files` decides, as for any queued job.
- **`OutputExists` re-pick** is one call, `Store::retarget` with the target that was refused. The store numbers it past the disk and every other row (`folder.1`, `folder.2`, ...), and only when the engine has no work directory for the content, because a job with one is continuing its own publish into its own folder.
- **A server step that fails** (a file lost, a rename that would replace one, an I/O error) fails the job `io`, with its folder as `storage`.
- **The live view** carries what the store does not: stage, bytes, speed. The holds in it come from the same read of the store the dispatcher decided on.
- **The view's speed is the engine's, not a sum of the jobs'.** `Board` counts the bytes every job writes (from each job's first report, so what an earlier run left is not counted) and keeps `(time, bytes)` each time a fetching job reports. The speed is the bytes over the last 10 s of wall time, divided by that time, 0 until that time is 2 s long, and measured again by the broadcaster each second, so it holds while one job hands the slot to the next and falls to 0 once nothing was fetched for 10 s. It feeds the page header, the SABnzbd `kbpersec`, `speed` and `timeleft`, and the Prometheus speed. A row's own speed, and the dispatcher's time left, are the engine's per-job `bytes_per_sec`: bytes over fetching time, faded over about 5 s, 0 for the job's first 2 s of fetching and kept across a pause (`fusenet` `scheduler/rate.rs`). SABnzbd's `BPSMeter` measures its one speed over at most 5 s.
- **`Engine::work_dir()`** is new: the dispatcher needs the directory the engine was built with to name where a failed job's files are and to tell whether the engine has begun a job.
- **The row is committed before the engine suspends.** HP2's order, so a crash after the commit leaves a queued job with its work and its journal (`after_suspend_commit`). A job that ends another way in the window (an error, its last article) finds its row waiting: the error is dropped and the next submit meets it again, and an engine that finished the job answers the next submit with its record (`finished_earlier`).
- **A suspend needs no other job.** The user's pause of the only job suspends it too, which frees its connections.
- **A job's age starts when this process submits it**, so a job that was suspended and resumed waits another 30 s before a higher priority can take the slot again, which keeps two jobs from trading the slot back and forth. It has run long enough at 30 s exactly (`at least 30 s`) and has too little left at 60 s exactly (`more than 60 s`). A job with no speed (it is paused in place, or has not started) counts as having more left.
- **`Force` is exempt from the global pause**, the user's and the disk's alike: it is submitted under it, and is not paused in place. The engine's own disk check at submit still holds a `Force` job that does not fit. A `Force` job does not suspend another `Force` job, and a higher priority that is not `Force` is no candidate under the pause.
- **Nothing preempts while a row is held for the servers**, because no other job would be delivered either.
- **The M3 column is gone as code.** `tests/dispatch_rule.rs` has a case for each row of the table at M4, and the rows where the columns agree keep the cases they had.
- **A changed server list probes at once.** `EngineSlot::servers_changed` drops a probe that asked the old list and asks the held queue again with the new one, less the servers whose login, as it is now, was refused: a save of another server costs a refused one no login.

### Tests

| File | What it proves |
| --- | --- |
| `tests/dispatch_rule.rs` | One case for every row of HP1's "From M4" column, HP1's `SubmitError` table and HP20's outcome table, the strike count, the numbered folder, and the probe's article. The preemption rule is held at its boundaries (30 s, 60 s, no speed, the timing the world names, a job past its first pass, a row held for the servers, a paused or owned or equal candidate) |
| `tests/dispatch_suspend.rs` | The rows of M4 against a real engine and server: a pause suspends the job and frees the slot (the row waiting and paused with its bytes, the next job running, nothing fetched meanwhile, no failure and no warning, at most the articles in flight fetched again, a restart, a delete with and without `del_files`); a higher priority takes the slot after the timing rule, by the rule's own timer; a job with little left keeps it; a `Force` job takes the slot under the pause and the pause then holds the rest; a `Force` job that has the slot is not paused in place; and, in a repair's recovery fetch (the `dod2-repair` fixture, six articles missing, a server that answers after 600 ms), a pause, a higher priority and a `Force` job do not stop the job, and the global pause does not hold the fetch |
| `tests/dispatch_cleanup.rs` | What a delete leaves to remove from the disk: for a queued, a cancelled, a finished-anyway, a completed and a failed job, with and without `del_files`, with a folder or an NZB another row shares, and the folders a delete may never touch (one in a category's full path goes only while a category has that path; a category's folder, or one holding it, never) |
| `src/live.rs`, `src/post.rs`, `src/dispatch/timing.rs` unit tests | Stage mapping and the one message for a burst of changes; the rename rule, the `pp` mapping; the plan's probe schedule |
| `tests/dispatch.rs` | A job runs to `Completed` with files that match the post and nothing left in the work directory; history never shows `Completed` before the folder is whole; priority and position order with two jobs never at once; the queue's pause keeps the slot with the job paused in place, and resuming it runs it on; a user's pause survives a pause and a resume of the queue; a timed pause; no engine, then an engine with no restart; queue delete of the active job; history deletes with and without `del_files`; the live view |
| `tests/dispatch_holds.rs` | A queue held for the servers with its next probe an hour away is probed at once with the new list when the servers change, and so is one held after a save that came while the probe judging a job's end was out, whose refusal of the old login is dropped. A job that ends on refused logins leaves every refusal kept, sixteen times running. Three queued jobs under a refused login, under a server that drops every body and under one that closes every session: all held under their ids, history empty, all complete when the fault clears (the refused login once `unblock_servers` asks, since the probe does not try it again). A job whose own articles fail while the servers answer: two resubmits, then Failed `incomplete`, never held. A disk hold released when the room returns while a job that fits runs. A busy hold with no strike. A held job deleted with its work directory |
| `tests/dispatch_restart.rs` | A graceful stop and a start resume the active job under its id. A job in its server step finishes from its stored input, with each rename made once, and fails rather than replace or lose a file. A lost NZB file. Orphans are kept. `begin_run` for each combination of clean exit and boot id. The power-loss rule: every article fetched again, strikes and progress gone, a failed job's files kept and its journal marked; a job a user pause suspended loses its files and its progress and keeps its pause (V8); not applied after a clean stop; waiting for an engine |
| `tests/dispatch_crash.rs` (feature `crash-points`) | A child process aborts at each point above, the parent reads the state the plan's table gives, a second child ends the job `Completed` under the same id with files that match, one history row and no work directory. `after_suspend_commit` leaves a waiting, paused row and its work, and the resume completes it. `mid_delete` leaves a folder and no row. `mid_power_loss` leaves the marker, and the third run downloads from nothing |
| `tests/dispatch_bulk.rs`, `dispatch_orphans.rs`, `dispatch_probe.rs`, `dispatch_cancel_pp.rs`, `add_stored.rs` | The M11 modes that act on the dispatcher's work, each against a real engine, store and server: the [bulk deletes](docs/sabnzbd-tier3.md#the-bulk-deletes), [the orphans](docs/sabnzbd-tier3.md#the-orphans), [`unblock_server`](docs/sabnzbd-tier3.md#unblock_server-and-disconnect), [`cancel_pp`](docs/sabnzbd-tier3.md#cancel_pp) (with the unit test in `src/dispatch/tests.rs`) and the add of the NZB of an orphan |

Run the crash suite with `cargo test -p fusenet-server --features crash-points --test server -- crash_points:: dispatch_crash::`, and the holds and the power loss through the binary with `cargo test -p fusenet-cli --features crash-points --test cli -- serve_holds:: serve_suspend:: serve_servers:: dod:: serve_ui_restore::a_crash_during_a_restore`. The same rows of M4 through the binary and the SABnzbd API are `fusenet-cli/tests/serve_suspend.rs` (its preemption test needs `--features crash-points` too, for the quick clock), and a server edit that releases a held queue with no restart is `serve_servers.rs`. The tests in `dispatch_holds.rs` and `dispatch.rs` use `/dev/shm` for the work and complete folders when it exists, because the disk-hold test fills the disk and needs one that few write. It takes a `fusenet_testserver::DiskFiller`: a lock on `/dev/shm` that no other filler of the machine holds meanwhile, a filler of at most a quarter of the free space, and a job size read after the filling (the free space with the filler plus half of it), so a test that uses or frees less than half of the filler at the same time changes no verdict.

## Files in folders others may write

A file or folder in a place someone else may write is reached through the descriptor of the folder it is in and never through a link (`unfollowed.rs`, and the engine's `finish.rs`), with three windows left. Publish holds descriptors from the job folder's parent down, and resolves that parent (`complete_dir` or a category folder) by name once, following links: whoever may write `complete_dir` can swap a category folder in that moment and put a new job folder where the link points, though `mkdirat` and `linkat` never replace anything. The steps after publish (the deobfuscate renames of `post.rs`, the scripts, the app's import) act by path, so a job folder swapped for a link once publish ends redirects them; the permissions walk does not, since it starts with an `lstat` of the job folder through its parent's descriptor. A link at `added/` is followed on the rule of [the watched folder](#the-watched-folder), and its target is then opened by name, so a folder on that path that others may write can be swapped after the check.

## The server step and the numbers (M5)

What the run side of the downloader does to a finished job, and what it keeps count of.

| Where | What |
| --- | --- |
| `post/deobfuscate.rs` | `renames(files, folder)`, a pure planner over the published files and their sizes. The largest file's stem (its name before the last dot) must be 16 or more hex digits, or 24 or more base32 characters, with at least one letter and one digit. That file and every file in its directory that has the stem (`<stem>.mkv`, `<stem>.en.srt`, a bare `<stem>`) become the folder's name followed by what came after the stem. Nothing is planned when a new name is taken by a file of the post (in any case) or would pass 255 bytes |
| `post.rs` | `plan` puts the renames in the step's input, which `begin_moving` commits with `post_step` before the first rename, so a restart makes what is left of the same plan (the crash point `mid_rename` is in the loop). History's `Moving` stage says each rename |
| `post/permissions.rs` | `apply(folder, mode)` after the renames: the folder and every folder under it get `mode`, every file `mode` without its execute bits. A folder is changed before it is read, and a link is never followed. The walk keeps its own list of the folders still to visit, each as its path below the job's folder, and opens one again when its turn comes, name by name, each a folder and none a link, so it holds a few descriptors however deep the tree. Each entry is judged with `lstat` through its folder's descriptor, opened through it with `O_NOFOLLOW`, judged again by what opened and changed with `fchmod`, so an entry another user swaps for a link during the walk passes the mode to nothing outside the job. An entry that cannot be opened, such as a folder of mode 000, is changed by its name only when no one but its owner may swap it in its folder (`unfollowed::only_owners_replace`); otherwise it keeps its mode. A path it cannot change is a `warning` row, not a failed job |
| `dispatch/hold.rs`, `domain/watchdog.rs` | The disk watchdog: every `Timing::disk_recheck` (5 s) `judge` reads the free space of the work and complete disks against `download_free` |
| `http/sab/speed.rs`, `http/api.rs` | `config&name=speedlimit` and `set_pause` |
| `follow.rs`, `store/stats.rs`, `domain/stats.rs`, `http/sab/stats.rs` | `server_day`, `server_stats` and the sizes of the history header |
| `dispatch/remove.rs`, `store/moves.rs` | `history_retention` |
| `dispatch/partials.rs`, `store/moves.rs` | The partial files of failed jobs, a week after they failed |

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

A disk pause is the global pause's `disk` reason, so the user's pause and `pause_int` do not undo it and it does not set the `paused` of `queue`. Verify, repair, unpack and publish are not stopped by it, because the engine's pause does nothing in them. It reads the work and finished folders only, not a category's full path on another disk; the engine's own space check of a job's folder still holds that job. A disk hold is released when its disk has what the job needs beside what the engine's running jobs are promised there, and `download_free` on top, so a job is not released into the pause its own files would cause, nor refused again by the engine. The pause is stored, so a restart keeps it and judges it by the same rule.

### The speed limit and `pause_int`

`config&name=speedlimit&value=V` reads `V` as SABnzbd's `limit_speed` does: a number from 1 to 100, or one with a `%`, is a share of `bandwidth_max`; any other number is bytes a second, with `K`, `M`, `G`, `T`, `P` in 1024s (`2M` is 2,097,152); `0`, nothing and words lift the limit. The rate is written to `rate_limit` in the settings file through the config writer, which applies it to the engine (`Engine::set_rate_limit`), so the running job follows within two seconds and a restart keeps it. `speedlimit` and `speedlimit_abs` of `queue` and `fullstatus` are derived from the file (the percent is `rate_limit` over `bandwidth_max`, at most 100). `config&name=set_pause&value=N` is the global pause until now plus `N` minutes (`pause_all(Some(until))`), which `pause_int` counts down as `M:SS` and a restart keeps; 0 or less resumes, as in SABnzbd.

### The numbers

The follower of each job adds what the servers sent in its run to `server_day`: every `Timing::stats_flush` (5 s) and when the run ends, however it ends, from `Progress::server_bytes` and `server_articles`. It writes the difference from what it has written, because the engine counts each run from zero, so a job that is suspended and resumed counts each run on its own and the sums are the servers' own (E-F18). A row is `(server, UTC day)` with the bytes, the articles asked for and the articles that arrived. A server is counted under the `name` the settings gave it when the job was submitted: the dispatcher hands the follower the list it submitted, so two servers with one login, or two accounts at one address, are two names. `mode=server_stats` is the sums over all servers and, for each configured server and each that has days, its sums, its bytes by day and its articles by day, with today at zero for a server that sent nothing. The history header's four sizes are one SQL read of the same rows (`Store::server_sums`).

### Retention

`history_retention` is applied when a job has ended, when the setting differs from the one history was last pruned to (the watchdog's five-second look reads an edited file), and once an hour. `days:N` lets go of the finished jobs that finished before now less N days, and `number:N` of all but the N that finished last. A published folder is never removed, a completed job's or the one a failed job's server step put its files in (its script failed, or a restart cut it short), because it is the user's whatever history says. What the engine left for a failed one (its work directory) is discarded with its row, unless another job that is not finished, or another failed one, has the same NZB (`Files::Leftovers`).

**The partial files of a failed job are deleted a week after it failed, and its row stays** (the operator, 2026-12-22; `PARTIALS_KEPT_SECS`, no setting). A retry before that goes on from them; one after it downloads everything again from the stored NZB. `dispatch/partials.rs` looks at the first pass with an engine and then once an hour. It asks the engine for its job directories and the store for the failures of each, so a look costs as much as there are directories, whatever the length of history, and nothing but a read of one directory when there is none.

- Rows with one NZB share one directory. It stays while a job that is not finished has the NZB, and until the last failure of it is a week old.
- The row changes first, in the write that finds nothing keeps the files (`Store::lose_partials`: no `storage`, zero bytes done), and then the engine discards the directory, in a task beside the dispatcher's own work and one directory at a time. The dispatcher submits no job for that NZB meanwhile. So a retry or an add that commits before the write keeps every file, and one after it starts at nothing. A crash between the two leaves a directory that the next look takes.
- Its journal must be a week old as well (`Engine::last_written`), since `fusenet download` may share the work directory and have left files today for an NZB that failed here long ago. A journal whose age cannot be read keeps the files.
- `storage` alone says where the files are. The engine's message ends with the same path for a job whose articles are missing, and that end is left out of `fail_message` and the stage log when the job fails, and of a row that an earlier version wrote when its files go.
- A directory the engine will not discard is its rows' `storage` again and is tried at the next look. That, and a work directory that cannot be read, is one line in the log until it changes.
- A work directory that no row has is an orphan, and is kept as before.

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
| `tests/post_permissions.rs` | The mode on a real tree: folders whole, files without execute bits, to any depth, twice, a link not followed, files and a folder swapped for links while the walk runs not followed, a tree 300 levels deep walked whole under `prlimit --nofile=64`, a closed folder opened, a missing folder a refusal |
| `tests/dispatch_disk.rs`, `tests/dispatch_holds.rs`, `src/domain/watchdog.rs` | `download_free` above the room pauses downloading with one warning and a job waits, the pause is lifted only a tenth over, a job that downloads is paused in place and goes on, a removed setting lifts the pause, a `Force` job runs under it; a disk hold is released only with `download_free` on top |
| `tests/server_day.rs`, `tests/dispatch_stats.rs`, `src/domain/stats.rs`, `src/follow.rs` | Adding to a row never replaces it (64 tasks at once), the sums of the database are the sums of the rows at every boundary, the calendar at midnight, across a year and on a leap day; a completed, a failed and a suspended and resumed job are counted, and the sums are the test server's own byte count and BODY requests; bytes are in the store while a job downloads |
| `tests/history_retention.rs`, `tests/dispatch_retention.rs` | `days` to the second, `number` with ties, archived rows, nothing unfinished touched, the counter; as a job ends, as the clock passes and as the setting is edited, with a completed job's folder kept and a failed job's work directory gone |
| `tests/partials_store.rs`, `tests/dispatch_partials.rs` | The partial files of failed jobs: a week to the second by a clock the test sets, a job of the same NZB in every stage, the row's `storage` after; and on a real engine and news server, the files gone and the row kept, a retry that fetches everything, a retry at sixteen moments of the discard and one under way, a directory in use, a month's backlog, and what is said once |
| `fusenet-cli`: `serve_speedlimit.rs`, `serve_post.rs`, `serve_watchdog.rs`, `serve_stats.rs`, `serve_retention.rs`, `sab_conformance.rs` | The binary: the news server's byte count follows a limit within two seconds of each change; deobfuscation and permissions in history and on the disk, a reload changing the mode of the next job; the 9 PB setting pausing the queue and lowering it going on; the sums across a suspended and resumed job, two servers and a restart; `number:2` and an edit to `number:1`; and the recordings of `config_speedlimit_*`, `config_set_pause` and `server_stats` replayed |

## Scripts (M11)

A job's post-processing script, with SABnzbd 4.5.4's arguments inside the plan's rules. [`docs/web-server/research/scripts.md`](../../docs/web-server/research/scripts.md) is the contract: what 4.5.4 does, file and line, what fusenet does, and what it does not keep.

```mermaid
flowchart LR
  m["Moving: renames, permissions"] --> r{"the job has a script?"}
  r -->|"no"| c["Completed"]
  r -->|"yes"| s["commit Running, script_started"]
  s --> j{"judge: in a fresh look at scripts_dir?"}
  j -->|"no"| w["Completed, Cannot run script, a warning"]
  j -->|"yes"| x["execve, no shell, cleared environment, timeout"]
  x -->|"exit 0"| c
  x -->|"another code, a signal, the timeout"| f["Failed, kind script, the last line"]
```

| Where | What |
| --- | --- |
| `domain::ScriptName` | One plain file name: no `/`, no control character, no leading dot, not `None` |
| `post/script.rs` | `judge` (a regular file with an execute bit whose real path is inside `scripts_dir`), `list` and `listed` (fresh each time), `arguments` and `environment` (the contract, pure), `run` (the process, the merged pipe, the last 64 KiB, the timeout), `verdict` (`script_line` as SABnzbd writes it, and whether the job passes) |
| `post.rs` | `Step::script` after `Moving`: `begin_running`, the run, then `complete` or `fail` with the `Script` stage and `Report::script` |
| `dispatch.rs` | `script_cut_short`: a row a start finds in `Running` is failed, not run again |
| `add/choice.rs` | `choose` and `category_script`: an add's `script`, else its category's, else `*`'s |
| `http/edit.rs`, `http/api.rs`, `http/sab/info.rs` | `change_script` against the listing; `get_scripts` |
| `[downloads] scripts_dir`, `script_timeout` | `fusenet-config`. The file sets them, never the API; the dispatcher reads them through `DownloadRules::scripts` when a job's step begins |

Decisions the plan left open:

- **A restart fails a job in `Running`** with "The script <name> was stopped by a restart; it is not run again". A script acts outside what the server can redo, so it never runs twice; `Running` is committed before it starts.
- **A script that does not start completes the job**, with `Cannot run script <name>: <reason>` as its line and a `script` warning: the files are whole, and a Failed row would make an app fetch the release again.
- **`script_timeout`** is 1 h unless the file says (1 s to 24 h). At the timeout the script's whole process group gets SIGTERM, and 2 s later SIGKILL, so a process it forked ends with it. The signal is sent by running `/bin/kill -TERM -- -<pgid>` (no libc binding, no new crate); where that program is missing, as in the distroless image, the script alone is killed at once, and what it forked runs on. A script that ended by itself is not followed by a signal, and a process that left the group (`setsid`) is out of reach. The output is read for 2 s more at most.
- **`script_log` is stored and never in the API,** as 4.5.4 strips it from history. The text is in the `job.script_log` column (migration 003), set when the script ends, and is `Report::script`'s `log` beside its `line` (`domain::ScriptOutput`), so a job that ran a script has both and any other has neither. It is the last 64 KiB of the script's standard output and error in the order written, as one text, with `[the first N bytes of output were not kept]` on a line ahead of it when more was written. It is plain text from a script. The History page shows it (`Entry::script`): a row's `<details>` holds `Script: <line>` as its summary and the log in a `<pre>`, printed by askama and so escaped, and a script that wrote nothing is the line alone. No native-API route reads it and the SABnzbd history slot omits it on purpose. 4.5.4's `/scriptlog?name=<nzo_id>` page is what the row replaces.

### Tests

| File | What it proves |
| --- | --- |
| `tests/scripts.rs` | Real files and processes: the listing and every refusal, the eight arguments, the working directory, the exact environment and nothing of the test process's own, exit codes, a signal, the timeout with leftover children (which die of SIGTERM, and which ignore it and die of SIGKILL after the grace), a script that ended in time left alone, 4 MiB of output kept as its last 64 KiB, stderr merged in order, a bad `#!` line |
| `tests/dispatch_script.rs` | A real engine and server: `Running` stored and shown while the script runs, exit 0 and exit 3, the timeout, a script gone, no `scripts_dir`, and a script replaced by a link out of the folder after it was listed, which never runs |
| `tests/dispatch_crash.rs` (feature `crash-points`) | `mid_script`: the restart fails the job and the script ran once; `before_outcome_commit` with a script: `Moving` redone, the script run once |
| `src/post/script.rs`, `src/domain/script.rs`, `domain/row/shapes.rs`, `domain/lifecycle/tests.rs` | The line rules, the name rule, the stored shapes and the moves |
| `fusenet-cli/tests/serve_scripts.rs` | The binary: `get_scripts`, `change_script` and its refusals, an add's and a category's script, a run that sees no secret, a failing and a hanging script |

## Media info

On a movie page or in an episode’s **Details**, choose **Media info**. The server reads the video’s codec, dimensions and HDR transfer function (PQ or HLG), audio languages, codecs and channel counts, embedded subtitles and nearby subtitle files. A sidecar must share the video stem, as in `Fjord.en.forced.srt` beside `Fjord.mkv`.

The [container](../../packaging/README.md#media-inspection) includes ffprobe and prlimit. A standalone Linux installation needs `/usr/bin/ffprobe` and `/usr/bin/prlimit` for embedded tracks. Sidecar names remain available without them. A missing or unreadable file, an unsupported format or a header beyond the read limit can leave the details unavailable.

Only a stored library path can select a file. The server refuses links, opens each component relative to its directory and sends at most 32 MiB of the video through standard input. It pins the input format and allows only the pipe protocol. Each probe has 512 MiB of address space, five CPU seconds and ten seconds of wall time. At most two run at once. The server accepts at most 256 KiB of probe output and shows up to 64 streams and 32 sidecars from the first 4,096 entries in the folder.
