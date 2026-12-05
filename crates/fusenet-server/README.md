# fusenet-server

`fusenet serve`: one process that downloads like SABnzbd, searches usenet indexers like Prowlarr, and speaks both of their APIs. The build plan is [`docs/web-server/plan.md`](../../docs/web-server/plan.md). This crate is being built milestone by milestone, so this file lists only what exists: the M2 skeleton. The [server](#the-server) runs, with auth, a first run and `/setup`, and takes no jobs. [The HTTP layer](#the-http-layer) and [the store](#store) are below it. [The outbound client](#the-outbound-client) is the first piece of M3.

## The server

`fusenet_server::run(ServeOptions)` is `fusenet serve`. The startup order is the plan's:

```mermaid
flowchart TB
  p["config path rule"] --> l["lock the data dir"]
  l --> c["open the config, or make it with its keys"]
  c --> s["open the store, sweep nzb/tmp"]
  s --> b["bind the listener"]
  b --> m["meta: clean_exit 0, boot_id"]
  m --> live["live settings, engine if a server is enabled"]
  live --> w["config writer thread"]
  w --> seed["seed tv, movies, music once"]
  seed --> t["setup token while no password is set"]
  t --> serve["accept loop, router, handlers"]
  serve -->|"SIGTERM, SIGINT"| stop["stop listening, engine.shutdown 8 s, clean_exit 1, store"]
  serve -->|"SIGHUP, POST /native/v1/reload"| reload["reread the config"]
```

| Module | Owns |
| --- | --- |
| `serve.rs` | `run`, `ServeOptions`, `ServeError`, the signals, the stop |
| `settings.rs` | `Live`: the snapshot every request reads (keys, password hash, `Host` list), the engine slot (`EngineSlot`, a `watch` that holds the one `Engine` once an enabled server exists), live apply of a changed file, the default categories |
| `config_writer.rs` | `ConfigWriter`: one thread that owns the `ConfigFile`. Every edit, reload and secret store runs on it, one at a time, and is applied to `Live` before the caller hears of it. A key or password change ends every session |
| `app.rs` | `AppState`: what a handler reaches (settings, store, writer, hasher, the login limits) |
| `redact.rs`, `logging.rs` | The secret-value set and the name rules (`apikey=`, `password=`, ...) that every log line passes through; the log on stderr and in `logs/fusenet.log`; `Logs::announce`, the one way to print a line unredacted (the setup token) |
| `http/auth/` | `Keys` and their levels, the `Host` list (`host.rs`), the client behind a proxy and whether it is local (`proxy.rs`), PBKDF2 hashing behind a semaphore of 1 (`password.rs`), the session cookie (`session.rs`), the login and failure limits (`throttle.rs`) |
| `http/ctx.rs`, `handlers.rs`, `setup.rs`, `login.rs`, `native.rs`, `pages.rs`, `reply.rs`, `logged.rs` | A request as a handler sees it (who it is, whether its `Host` is checked, its form body, the same-origin check), the answer of each route of the table, the pages (askama templates in `templates/`), the request log |
| `admin.rs`, `reload.rs` | `fusenet auth set-password` and `rotate-key`, and the blocking request that tells a running server to reload |
| `crash.rs` | `crash_point!`, from the `crash-points` feature |

Decisions the plan left open:

- **Live apply.** `[web]` keys, `password_hash`, `auth`, `allowed_hosts`, `trusted_proxies`, `local_networks` and `auth_header` apply at once, because each request reads the `Live` snapshot (an `RwLock<Arc<Snapshot>>`). `listen`, `url_base` and `data_dir` apply after a restart, as HP15 says, so the router keeps the `url_base` it was built with. The first enabled `[[server]]` builds the engine into the slot; a later change to the servers, `work_dir` or `rate_limit` is saved and `Live::restart_pending` is true (`/native/v1/status` shows it) until the file matches what the engine was built with.
- **No password, `auth = external`.** A request through a trusted proxy that names a user in `auth_header` reaches the UI with no password set. Every other request goes to `/setup`.
- **Setup.** The news server is optional on the page (an empty host saves none). A config file that cannot be replaced still takes the password, in `secrets.toml`; the server and folders are then not saved, and a log line and a `warning` row say so.
- **A Host with a dot.** The machine's name is the kernel's hostname (`/proc/sys/kernel/hostname`) and `$HOSTNAME`. A fully qualified name the kernel does not know goes in `allowed_hosts`.
- **Cross-site posts.** `/login`, `/logout`, `/setup` and a session's `POST /native/v1/*` need an `Origin` (or `Referer`) that names the host. A request with neither passes: it is not a browser's cross-site post. A call by key is exempt.
- **Passwords** need 8 characters, here and in `fusenet auth set-password`.
- **`--listen`** overrides `[web] listen` for one run, and a first run writes it into the file it makes.

### Handing the SABnzbd API over

`http/handlers.rs` sends rows 1 and 4 (`Route::Sab`, `Route::SabNoMode`) to `sab::answer(params, presented, app, facts)` and sends what it returns. The stand-in that answered `version` and `auth` there is gone. The handler builds the `Facts` from one `Snapshot`, so a reload in the middle of a request cannot mix two files:

| `Facts` field | Comes from |
| --- | --- |
| `settings` | `Snapshot::settings` |
| `api_key`, `nzb_key` | `Keys::api_key()` and `Keys::nzb_key()`, the keys as the settings resolve them (a key can live in an environment variable or a file) |
| `work_dir`, `complete_dir` | `Snapshot::dirs`, absolute: `ConfigFile::work_dir()` (`~` expanded, the engine's default when the file has none, relative to the working directory) and `[downloads] complete_dir` (relative to the file), each falling back to the setup page's default under the data directory |
| `data_dir`, `config_file` | `Startup` |
| `status` | `http::measure::status`: the process's uptime from `Startup::started`, its pid, `paused` (always false until M3), `statvfs` of both folders on a blocking thread (the nearest folder above one that does not exist yet), and the newest 20 `warning` rows of the store (`Store::recent_warnings`), oldest first, each as `WARNING` with its `kind` as the origin |

`sab::needs_status` says whether a request reads `status`, so only `fullstatus` and `status` with no action, from a caller the key check lets in, pay for the disk and the database. A 403 is written down as a `warning` row, at most one a minute from an address (`AppState::refused`), as it was before the swap.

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
- `tests/sab_access.rs`, `tests/sab_answers.rs` and `tests/sab_format.rs` hold the level of every mode of 4.5.4's `_api_table`, the `(access, credential)` grid with the feed key, each refusal and error body, the values of every M2 answer, that a secret is absent for every credential but the full key, and the formatters against numbers 4.5.4's own functions printed.
- `tests/shape.rs` and `tests/harness.rs` test the harness itself. The shape comparator (`tests/support/shape.rs`) is what the SABnzbd conformance tests will use: 150 of 150 recorded answers match themselves, and no single mutation that changes a type tree gets by.
- `tests/config_writer.rs` runs the config writer against real files, a store and the live settings: 32 concurrent edits all land with the comments kept, an invalid edit changes nothing, a file changed behind its back is refused until reloaded, a key or password change ends the sessions, and the first enabled server builds the engine.
- `tests/sessions.rs` covers the store's session, meta-delete and warning commands. `tests/crash_points.rs` (feature `crash-points`) aborts a child at each of the store's three crash points and reads the end state.
- `fusenet-cli`'s `tests/serve*.rs` run the whole server as a process; the README of `fusenet-cli` lists them.
- Unit tests in `src/http/` cover the credential grid, the table's matching and `UrlBase`, and, on a body that arrives chunk by chunk, that the rule pulls at most 64 KiB and one chunk before a key.

## SABnzbd mapping

`src/http/sab/` is the SABnzbd API as pure mapping: parameters in, the answer 4.5.4 would give out, from the settings and a few numbers the caller measured. It reads no file, no clock and no socket. It answers `version`, `auth`, `get_config`, `get_cats`, `fullstatus` and `status` with no action; every other mode is `{"status":false,"error":"not implemented"}` until its milestone.

| Item | Role |
| --- | --- |
| `sab::answer(params, presented, credentials, facts) -> SabAnswer` | The whole of it for the handler behind rows 1 and 4: key check, then `output=xml` (refused until M11), then the mode. `SabAnswer::into_response()` adds the headers SABnzbd sends |
| `SabParams`, `Output` | Mode, name, output and flags as `api.py` reads them. Only `output=xml` is XML; `text` is JSON |
| `required_access(mode)`, `authorize(access, presented)` | The level table as data: `version` and `auth` need no key, `addfile`, `addurl` and `addlocalfile` take the NZB key, and every other mode, a mode 4.5.4 lacks included, needs the full key. A missing key is `Denial::Required`, anything else that does not open the mode (the NZB key on a full mode, the feed key) is `Incorrect`. Both are 403, `text/html`, a plain body |
| `SabRequest::parse` | The typed request. `status` with any action but the five orphan and server ones is `fullstatus`. A queue priority that is not an integer is `expects integer value` before any job is read |
| `Facts` | The settings, the two keys resolved (the settings hold where a secret comes from, not its value), the absolute work and complete directories, and a `StatusInput` of uptime, pid, pause, the two disks and the warnings. `http/handlers.rs` builds it ([Handing the SABnzbd API over](#handing-the-sabnzbd-api-over)) |
| `config::get_config`, `config::get_cats`, `status::full_status` | One answer each, with the credential's `KeyLevel`: `api_key`, `nzb_key`, `fullstatus.apikey` and a server's password are in an answer only for the full key, and a password is `**********`, or empty when there is none |
| `format::{units, units_b, gib2, age}` | `to_units`, `"%.2f"` of GiB and `calc_age`, as `sabnzbd.misc` writes them |

`get_config` answers the twelve pinned `misc` keys with the fixture's types, `categories` with `*` first (from the file when it has one), and `servers`, which is left out when there is none, as SABnzbd leaves it out. A keyword is matched exactly. A section it lacks is `{"config":{}}`.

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

The fake-indexer bullets of HP12 (an item whose link points at a local listener, with `allow_private` off and on, and a key in `r=` and in a `/fetch/` path) wait for the indexer milestone: no indexer client exists yet to serve them. The two settings they would exercise are the `Purpose::Indexer` rows tested here.

## Plugging in

The handlers attach without a change to the router: `AppState` implements `Handlers` and `Credentials` (it reads the live keys), `[web] url_base` is the `UrlBase`, and the store's `nzb/tmp/` is the upload directory. `accept::serve` takes the listener `run` has bound, with the router inside `http::logged::Logged`. A handler that reads `Routed::body` (any route but `/api`) must bound what it reads: the router reads only `/api` bodies, and `Ctx::form` reads a form's at most 64 KiB in at most 10 seconds.

## Store

`src/store/` is the server's state on disk: the data-directory lock, the SQLite database, and the NZB files beside it. `src/domain/` holds the types its columns parse into: `NzoId`, `Priority`, `Pp`, `CategoryName`, `PhaseKind`, `Source`, `Target` and `Timestamp`.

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

### Entry points

| Item | Role |
| --- | --- |
| `DataDirLock::acquire(dir)` | The first step of `run`. An exclusive `flock` on `<dir>/fusenet.lock` (creating `dir` at 0700), with this process's pid written in. A second opener gets `LockError::Held`, whose message names the holder's pid |
| `Store::open(lock)` | Opens and migrates the database, sweeps `nzb/tmp/`, starts the writer thread, which keeps the lock until it stops. Blocking: call it at startup |
| `Store::stage(bytes)` | Writes a decompressed, validated NZB to `nzb/tmp/` and syncs it. Returns a `StagedNzb` that knows its content id (`JobId`). Dropping one that was never added deletes the file |
| `Store::add_job(NewJob)` | The writer publishes the file, syncs `nzb/`, commits the row, then answers. A taken id is `StoreError::DuplicateNzoId`: make a new `NzoId` and add again |
| `Store::job(&NzoId)`, `Store::queue(start, limit)` | A job, and the jobs that are not finished in dispatch order (priority, then position), as `StoredJob` |
| `Store::meta(key)`, `Store::set_meta(key, value)` | The `meta` table, by `MetaKey` (`LinkSecret`, `BootId`, `CleanExit`, `CategoriesSeeded`, `SetupTokenHash`, `CredentialsDigest`, and the rest of the plan's keys). The doc of `MetaKey` says each value's format |
| `Store::delete_meta(key)` | Removes a `meta` key |
| `Store::create_session(hash, now)`, `session(hash)`, `touch_session`, `delete_session`, `delete_sessions`, `delete_expired_sessions` | The UI's sessions, by the SHA-256 of the cookie's token |
| `Store::add_warning(at, kind, text)` | A row of the `warning` table |
| `Store::recent_warnings(limit)` | The newest `limit` rows of it, oldest first, as `WarningRow` |
| `Store::nzb_path(&JobId)` | Where the NZB of a job is |
| `Store::stats()` | Transactions and commands the writer has run |
| `Store::shutdown()` | Commits what was sent before it, closes the database, releases the lock, answers. Later writes get `StoreError::Closed` |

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
- **A write command.** Add a variant to `Command` in `writer.rs` with its `Reply`, an arm in `apply` and in `refuse`, and a public method on `Store` that calls `write`. A command is one statement, or its statements are wrapped in a savepoint, so one command's failure never undoes its neighbours in the batch.
- **A read.** A function over `&Connection` in `job.rs` or `meta.rs`, called through `Readers::read`.

### Tests

| File | What it proves |
| --- | --- |
| `src/domain/` unit tests | The `nzo_id` generator and parser (including every id in `fixtures/sabnzbd-api/`), the number and text conversions |
| `src/store/migrate.rs` unit tests | The schema from empty, reopen changes nothing, a newer database is refused, an upgrade leaves a private backup, a failed migration undoes itself, and the `job` table's `CHECK`s refuse the states the plan rules out |
| `tests/store.rs` | Open, restart, group commit (64 commands queued behind a busy writer commit in at most two transactions, with no sleep), reads while the writer is stuck, `shutdown`, file modes of the database |
| `tests/jobs.rs` | Add and read back, queue order and paging, a taken id, identical content, the sweep, a cancelled request leaving no file, modes of `nzb/` |
| `tests/lock.rs` | The lock against a second process (the test binary runs itself), a killed holder, the pid in the message |
| `tests/store_crash.rs` | Real children killed with SIGKILL at random moments lose no acknowledged add and leave a database that recovers (about 2 s). Under `strace -f -y`, an add is acknowledged only after its three syncs. A kill test cannot see a missing fsync, so each of the two catches what the other cannot. The strace test skips with a message where `strace` is missing or may not trace |

Run them with `cargo test -p fusenet-server`.

### Not built yet

- The crash points after the add (`after_first_submit_commit` and the rest of [HP2](../../docs/web-server/plan.md#hp2-queue-ownership-and-crash-safety)) come with the dispatcher. `after_tmp_write`, `after_nzb_rename` and `after_add_commit` exist.
- The hourly prune of `nzb/` and of old `release`, `indexer_event` and `warning` rows.
- Commands for the other tables: holds and outcomes on `job`, `release`, `grab`, `session`, and so on. The schema has them all.
- S4 ran on NVMe only. Run it again on the spinning disk or the Unraid share before the add path is called done ([S4](../../docs/web-server/spikes.md#s4-store)).
