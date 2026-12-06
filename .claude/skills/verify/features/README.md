# fusenet verification map

The maintained source for verifying what a user can do with `fusenet` today. Read this index, launch with the matching `scripts/launch.sh` flags, then follow the feature file.

## Baseline preconditions

- Run from the repo or worktree root. `cargo`, `jq`, `shasum`, `lsof` are on `PATH`.
- Launch with `.claude/skills/verify/scripts/launch.sh`; each feature file says which flags, `PAYLOAD` and `FIXTURE` it needs. `FIXTURE=<case>` serves `fixtures/e2e/<case>/` (PAR2 sets, RAR volumes, obfuscated names) instead of random files, and `.claude/skills/verify/scripts/all.sh` runs every journey with the launch its row names.
- Run `scripts/doctor.sh` and require every line `ok` before driving.
- Never drive a server this run did not start. `cleanup.sh` kills only the pid it recorded.
- A failed or interrupted job leaves `work/<job id>/`; the next download of the same NZB resumes it. A finished job leaves `out/<name>/`, and the next download of the same NZB exits 2 until `scripts/reset.sh` clears it.

## Driving conventions

- The harness is plain shell around the real `target/debug/fusenet`, started with `--config $CONFIG`, with `-o $RUN/out`, `$NZB`, and usually `--json`.
- Take JSON from stdout only. Anything meant for a person is on stderr.
- Use `scripts/capture.sh` for every command whose output is proof.
- Compare files by SHA-256 against `$RUN/expected.sha256`, never by size alone.
- Cleanup removes servers and scratch state, never `target/verify-evidence/`.

## Proof and skip reporting

- CLI proof is the command, stdout, stderr and exit code, plus the on-disk result and the server's counters.
- Record the feature ID with every artifact (the `evidence/<label>/` names do).
- If a precondition cannot be met, report the attempted command and the unmet precondition. Do not substitute another path and call it verified.

## Features

- [Download a clean post](./download-clean.md) covers `fusenet download` of a post with no missing articles, byte-identical output, text and `--json` modes (definition of done 1).
- [Inspect an NZB](./inspect.md) covers `fusenet inspect`.
- [JSON events and exit codes](./json-and-exit-codes.md) covers the event stream and exit codes 0, 2, 3, 4 and 7.
- [Interrupt](./interrupt.md) covers Ctrl-C, exit 130 and what stays on disk.
- [TLS](./tls.md) covers `tls = true` with `ca_file`.
- [Resume](./resume.md) covers the same command after Ctrl-C or a failure, the journal and the refetch count (definition of done 7).
- [Failover to a backup server](./failover.md) covers `priority`, articles the primary lacks, a primary that refuses the login (definition of done 8).
- [Rate limit](./rate-limit.md) covers `--rate` and `rate_limit`.
- [Repair from PAR2](./repair.md) covers missing articles rebuilt from PAR2, the `repair_planned` event, and fetching only the recovery volume the repair needs (definition of done 2).
- [Rename by hash](./rename.md) covers obfuscated file names restored from the PAR2 metadata (definition of done 3).
- [Extract RAR archives](./extract.md) covers native unpacking of RAR5 and RAR4 sets without external tools, `--keep`, `--no-unpack` and `--download-only` (definition of done 4 and 9).
- [Unpack while downloading](./direct-unpack.md) covers RAR sets, one or several and named in the NZB or only by PAR2 data, unpacked while their last volumes still arrive, the events that say so, `--no-direct-unpack`, and what a damaged volume does to the set it is in and to the others.
- [Pass 7z and zip through](./passthrough.md) covers a 7z or zip in a post: left packed in the output with a warning, exit 0, also password-protected ones.
- [Archive passwords](./password.md) covers `--password`, the NZB's `password` meta and `{{password}}` in the NZB file name, exit 5 and what is kept (definition of done 5).
- [Unrepairable posts fail fast](./unrepairable.md) covers the early stop, the exact message and exit 4 (definition of done 6).
- [Config check](./config-check.md) covers `fusenet config check`, in text and `--json`.
- [Pipelining](./pipeline.md) covers `pipeline_depth` in the config: several requests outstanding per connection, faster over a slow link, nothing else changed.

### Serve

`fusenet serve` is the web server of `docs/web-server/plan.md`. It is built milestone by milestone, so this section lists only what exists:

- M2: the skeleton.
- M3: the first usable slice, which takes jobs, downloads them and keeps a queue and a history.
- M4: the live queue, which suspends a job to free the slot.
- M5, the add side: a category's `pp` and `priority`, `no_dupes`, passwords and the watched folder.
- M5, the run side: the speed limit, a queue paused for some minutes, an obfuscated post named for its folder, permissions, and what each news server sent.
- M6: the per-indexer Newznab feeds and download proxy.
- M7: the aggregate feed, the search and the grab.
- M8, the UI: the Queue, History, Search, Indexers, Settings and System pages (Apps, Log and Orphans are not built).
- M9, SABnzbd's Tier 2: the dashboard reads, `set_config`, the edits of a waiting job, `retry`, `addlocalfile` and `/metrics`.
- M9, Prowlarr's Tier 2: the reads that dashboards make of `/api/v1`.
- M11, SABnzbd's Tier 3: `output=xml`, the full `get_config`, `set_config_default`, key rotation, `test_server`, backups, the bulk deletes, the orphans, `showlog`, `browse`, and the modes that stop the process.

Launch with `scripts/launch.sh --serve`; add `--serve-news` to give it the test server as its news server from the start, `--serve-indexer` to list a fake Newznab indexer beside it, and `--serve-crash-points` for the build the crash and hold journeys need (a second build, `target/crash-points/`, a few minutes the first time).

- [Serve: first run, keys and login](./serve-auth.md) covers the config file a first run makes, the setup token on stdout, `/setup` with the test server as the news server and the engine running with no restart, the key levels and their refusals on the SABnzbd (a request with no `mode` included), `/api/v1` and Newznab surfaces, `version`, `get_cats`, `fullstatus` and `get_config` read through `curl` before and after `/setup`, the Host check, the login and its cookie, `fusenet auth set-password` and `rotate-key` against the running server, SIGHUP and SIGTERM.

- [Serve: the UI in a browser](./serve-ui.md) covers the pages behind the login in headless Chrome: the login form, the Queue page against the API's queue, a hostile job name as text, a running job's bar and speed moving from the live stream, the row and queue buttons with the CSRF token, the History page against the API's history (a job that finishes arrives with no reload, the filters, Retry, Archive, Delete and its files), Log out everywhere, the Queue and History pages in light, dark, desktop and phone width as PNGs, and no CSP violation or script error. It says SKIP without Chrome and Node 22.
- [Serve: the Settings and System pages](./serve-settings.md) covers News servers (add, edit, turn off, delete, Test server with the stored password, the mask, a password from the environment refused), Categories (the default one first, a hostile name as text), Downloads (the speed limit read back by the SABnzbd API, an empty field taking its key out, the file's words on a refused value), Security (a new password and a new key that end the other sessions and keep the browser's), an outside edit found with Reload config, and System (version, folders, disks, what each server sent, what needs attention, the warnings), with `config.toml`'s comment kept by every save and the pages as twenty PNGs. It says SKIP without Chrome and Node 22.
- [Serve: built-in HTTPS](./serve-https.md) covers `tls_cert_file` and `tls_key_file`: the chain the server sends, the ALPN a client that offers h2 first gets, a cleartext request to the port, a client that trusts another CA, the API, the first-run line and a `Secure` session cookie over HTTPS, `fusenet health` and `fusenet auth set-password` reaching the server through its certificate, and the exit 2 with its message for a key of another certificate and a file with no PEM in it.
- [Serve: adding jobs](./serve-add.md) covers `addfile` as the part `name` and as `nzbfile`, a `.nzb.gz` upload, `addurl` as Prowlarr sends it (the query and an empty `POST`), as Mylar does (a form body) and as a plain `GET`, uploads that are no NZB, and each job ending `Completed` in `$WEB_COMPLETE/<category>/<name>` byte for byte.
- [Serve: the watched folder](./serve-watch.md) covers `watch_dir`: a dropped NZB added after two quiet polls (5 s apart) and moved to `added/`, a copy that goes on not taken early, `.nzb.gz`, and what is left alone or warned about.
- [Serve: archive passwords](./serve-passwords.md) covers every form of a password (`password=`, `{{pw}}`, `name / pw`, `name password=pw`, in the name or the file's name) unpacking `dod5-password-*`, the list a job keeps in order, a job with no right password, and a link whose file name carries one.
- [Serve: duplicates](./serve-dupes.md) covers `no_dupes` (discard, pause, fail, tag), the label of an alternative, and the series key in history.
- [Serve: history while a job finishes, and its removal](./serve-history-handoff.md) covers what Sonarr's polls see (only its sixteen statuses, the job never in neither list), a `Completed` that shows a whole folder at the poll that first shows it, with the two files a poster named for a hash renamed for the folder and the stage log saying so, `[downloads] permissions = "0750"` applied (750 on the folders, 640 on the files), `server_stats` and the history header's sizes agreeing with the news server's own count, Sonarr's removal (`del_files=1&archive=1`), and a failed job's work directory removed by `del_files=1&archive=0`.
- [Serve: a crash at any point, then a restart](./serve-restart.md) covers `FUSENET_CRASH_AT` at eight points (it needs the crash-points build), what each leaves on disk (`mid_rename` one of two renames made), and the same `nzo_id` ending `Completed` after the restart with the post's hash-named files renamed for the folder.
- [Serve: outages and a full disk hold jobs](./serve-hold.md) covers a refused login, a dead port, no news server at all, and a disk too small for a job: the label, the queue's own `paused` untouched, no failed row, and the same ids completing when the file is put right or the room returns.
- [Serve: pause, resume, priority and delete](./serve-queue-control.md) covers the queue actions of the one-job-at-a-time queue: one job and the whole queue paused and resumed, a pause of the active job that suspends it and frees the slot, the slot kept under the queue's pause, `priority` and `{"position":N}`, a higher priority that takes the slot after 30 s, a `Force` job that runs under the pause, queue delete of a waiting and of the active job, and the refusals for the NZB key.
- [Serve: the speed limit and a timed pause](./serve-speedlimit.md) covers `config&name=speedlimit` as a percent of `bandwidth_max` and as bytes a second, held within a fifth by the running job and written to `rate_limit`, lifted by `0`, the `speedlimit` and `speedlimit_abs` of the queue header and `fullstatus`, and `config&name=set_pause`, whose `pause_int` counts down while a job waits and which `value=0` ends.
- [Serve: an indexer's Newznab feed](./serve-newznab-feed.md) covers `/{id}/api` and `/api/v1/indexer/{id}/newznab`: the indexer's caps under fusenet's name, Sonarr's test sequence, a link of fusenet's own on every item with the feed key and a token, no indexer key in any response, log or database page, who may ask, the 5 minute cache and what goes upstream.
- [Serve: downloading a release through its link](./serve-newznab-grab.md) covers `/{id}/download`: the NZB byte for byte, `Content-Disposition` from the stored title, the 24 hour copy on disk, the upload that names its release, takedowns, the grab limit, tokens that do not verify, and links revoked by `rotate-key feed`.
- [Serve: the aggregate Newznab feed](./serve-newznab-aggregate.md) covers `/newznab/api` and `/api?t=` over three indexers: the union of their caps, Sonarr's test sequence, the RSS rule, one post that two indexers list as one release (the better priority's copy), order and pages of the merged releases, links that name the indexer that listed each, who may ask, and an indexer that is rate limited and left out.
- [Serve: searching and grabbing at /api/v1/search](./serve-api-search.md) covers Prowlarr's `GET /api/v1/search` (the 32 fields of `ReleaseResource`, `downloadUrl` rewritten, the full key only) and `POST /api/v1/search` and `/search/bulk`: a grab that completes in the category of the release's number with a history row that names the release, 404 for a release no search listed, 409 for one that cannot be had.
- [Serve: searching and grabbing in the UI, and the Indexers page](./serve-search-grab.md) covers the Search page in headless Chrome over three indexers (the aggregate's releases in the API's order with the better priority's copy of a post two list, where a grab would land, an indexer that is rate limited named above the results), one click on Grab and the row's state (Queued while the queue is paused, Downloading with a percent, Completed, the history agreeing, the release marked on the next search), and the Indexers page (health and the hold's reason, the key as `**********`, the private-address warning, Test lifting a hold), with both pages in light, dark, desktop and phone width as PNGs. It says SKIP without Chrome and Node 22.
- [Serve: the SABnzbd Tier 2 modes](./serve-tier2.md) covers `translate`, `get_scripts`, `warnings` (a refused key listed, then cleared), `server_stats` against the news server's own count, `get_files` of a waiting job, `queue` `rename` and `change_cat`, `set_config` and `del_config` of a category (the file differing by one table, then as it was) and of the misc keywords, what is outside the allowlist (`not allowed`, the file untouched), `retry` of a job that failed on an unwritable folder (a new id, no article asked again), `addlocalfile` (the full key under `local_roots`, one refusal for a link that leaves it and for the NZB key) and `/metrics` (the full key, 401 with no body for every other).
- [Serve: post-processing scripts](./serve-scripts.md) covers `get_scripts` over a real `scripts_dir` (no file without an execute bit, hidden file or link out of the folder), `change_script` with a listed name, `None` and five refused names, a category's script running once on the finished folder with SABnzbd's eight arguments and no key, password or server variable in its environment, `script_line` and the `Script` stage in history, a script that exits 2 failing the job with `Exit(2): <line>`, and one that hangs killed at `script_timeout`.
- [Serve: Prowlarr's Tier 2 reads](./serve-prowlarr-reads.md) covers `GET /api`, `/ping` and `GET /api/v1/system/status`, `/indexer`, `/indexer/categories`, `/indexerstatus`, `/indexerstats`, `/health`, `/history` and `/tag` with the fields of Prowlarr's OpenAPI, the counts the database holds, an indexer that stops answering (in the status list, its resource and health, until `POST /indexer/testall` finds it answering, across restarts), and a grab that names its indexer with a string.
- [Serve: the SABnzbd Tier 3 modes](./serve-tier3.md) covers `output=xml` read by a real XML parser against the JSON of the same request (a job named with `<`, `&` and a quote, a refused key still plain text), `get_config` in full (158 keys of `misc` and `default_pp`, `logging`, the notification sections, nothing secret below the full key), `set_config_default` (the file differing by two lines, then what it was; `complete_dir` `not allowed`), `showlog` (an attachment with every secret taken out), `purge_log_files`, `create_backup` (modes, and a copy of the database that lists the jobs), the bulk deletes of the queue and the history (`del_files`, `archive=false` that is no delete, `archive=0` that is), the orphan folders a suspended job leaves (`fullstatus`, `add_orphan` asking the news server only for what the folder lacked, `delete_orphan` and `delete_all_orphan`, a name like `../x` removing nothing, no job's folder touched), `browse`, `test_server` (a success, a wrong password, a loopback address that is no server of the settings, with a listener that sees no connection), the modes that answer what 4.5.4 answers without the feature, the rotation of both keys (the old key refused at once, a session ended, no key in a log), and, in a second journey, `shutdown`, `restart` and `restart_repair` with a job downloading: the answer whole, exit 0 or 75, the clean-exit flag, and the same job completing after the restart.

## Not mapped yet

These have no journey here: either the CLI has no surface for them or the fixtures cannot reach them.

- Pause and cancel are library calls with no `fusenet download` surface (`fusenet serve` has them, see [serve-queue-control](./serve-queue-control.md)). The engine's retries, backoff, penalty box and connection limits likewise have none. The engine tests prove them, not this skill.
- Nested archives are not unpacked: an archive inside an archive stays a file in the output (`fixtures/e2e/nested-archive`). There is nothing to verify beyond that, and no journey.
- Exit codes 1, 6 (a RAR feature fusenet cannot unpack) and 7 (IO, disk full) have no journey. `crates/fusenet-cli/tests/exit_codes.rs` drives 6 (a RAR with a symbolic link in it) and 7 (a read-only output directory, a file where it should be) through the binary. Nothing a user does reaches 1: it means a bug. The text of every failure, with its exit code and hint, is pinned in `crates/fusenet-cli/tests/messages.txt`. Damage that needs more than one recovery volume, corrupt or bad-CRC articles, `connection_limit` and TLS certificate failures in `config check` are covered by `crates/fusenet-cli/tests/` only.
- `progress` events carry `stage_fraction` while a stage runs. The stages of these fixtures end within one 250 ms progress tick, so no run here has one to assert on.

- `fusenet serve` has no journey for Apps, Log or Orphans (they are pages that say they are not built yet), for the frame test of the Queue page at 300 rows and the CPU of 50 streams (`crates/fusenet-cli/tests/serve_ui_load.rs`, `#[ignore]`d because they measure), for the CSRF token with a foreign `Host`, `local_bypass` and a trusted proxy (`serve_ui_session.rs`), for a pause, a higher priority or a `Force` job meeting a job past its first pass (`dispatch_suspend.rs`, `serve_suspend.rs`), for a history delete of a row still in post-processing (a window of milliseconds; `crates/fusenet-server/tests/dispatch.rs`), for `local_bypass`, `external` and trusted proxies (they need a source address other than 127.0.0.1, which `crates/fusenet-cli/tests/serve_auth.rs` binds), the login limits (5 failures from an address, 30 in all, then 429), the connection and body limits (`serve_limits.rs`: 2,000 idle sockets, 50 MiB with no key, 32 connections from one address), and the value-level secret test (`serve_secrets.rs` and, for an indexer's key in `r=`, in a `/fetch/` path and in `comments`, `serve_indexer_secrets.rs`), the expiry of a link after 30 days, the 24 hour edge of the NZB copy, the backoff schedule and the prune (a manual clock, `crates/fusenet-server/tests/indexers_clock.rs`; a journey cannot move the clock), and an item link to the LAN or a redirect to the metadata address (`serve_indexer_safety.rs`). The crash points of the store (`after_tmp_write`, `after_nzb_rename`, `after_add_commit`), `mid_delete` and `mid_power_loss` need `--features crash-points` too: `crates/fusenet-server/tests/crash_points.rs` and `dispatch_crash.rs` drive them, and [serve-restart](./serve-restart.md) drives the eight the add and the run of a job reach.

`/maintain-verification-skill` adds a feature file when one of these gets a CLI surface.
