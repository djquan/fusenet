---
name: verify
description: Drive the real `fusenet` CLI (Rust usenet downloader) against a standalone `fusenet-testserver` and capture proof. Use after any change to crates/fusenet-cli, crates/fusenet-server, the engine's download or post-processing path (PAR2 repair, rename by hash, RAR extraction, passwords), config, exit codes, --json events, TLS or interrupt handling, or whenever a claim about `fusenet download`, `fusenet inspect`, `fusenet config check` or `fusenet serve` (first run, keys, login, the UI's pages and buttons in a browser, the Settings and System pages and what each form writes to `config.toml`, Host check, `fusenet auth`, adding jobs, the watched folder, passwords, duplicates, the queue and history, the names and permissions of a finished job, what each news server sent, holds, restarts after a crash, the speed limit and a timed pause, the Newznab feeds and downloads of an indexer, the aggregate feed, `/api/v1/search` and the grab of a release, the SABnzbd Tier 2 modes: `translate`, `warnings`, `server_stats`, `get_files`, the edits of a waiting job, `set_config`, `retry`, `addlocalfile` and `/metrics`, post-processing scripts: `get_scripts`, `change_script` and a category's script running on a finished job, Prowlarr's Tier 2 reads for dashboards: status, indexers, stats, history, health and `testall`, connecting Sonarr, Radarr and Lidarr in one step on the Apps page against real containers (what each holds, its own tests, a rotated key, a grab and an import), requests from the real Seerr in Docker (its test of fusenet, a film and seasons requested, their downloads, scans, a failed request, a delete), watched series: the series category whose folder is the library, adding a show from TVmaze, the watcher's search, grab and import of an aired episode into the library, and an unaired episode left alone, `fusenet import sabnzbd` and `fusenet import prowlarr` on the real files of SABnzbd and Prowlarr (the dry run, the keys, servers, categories, indexers and apps, what is left behind, `--replace`, a hostile zip), the SABnzbd Tier 3 modes: `output=xml`, the full `get_config`, `set_config_default`, the rotation of the keys, `test_server`, `create_backup`, `showlog` and `purge_log_files`, the bulk deletes of the queue and the history, the orphan folders, `browse`, and `shutdown`, `restart` and `restart_repair` with the exit codes a supervisor reads) needs evidence from the real binary.
---

# Verify fusenet

The surface is a CLI: `fusenet download <nzb>` (config file, `--json` line events, exit codes; it verifies, repairs from PAR2, renames by hash and unpacks RAR by default), `fusenet inspect <nzb>`, `fusenet config check`, and `fusenet serve`, the web server, with `fusenet auth`. The NNTP test server, which `scripts/launch.sh` starts, is the only server this skill keeps alive besides `fusenet serve` when `--serve` asks for it. Each journey runs the real `target/debug/fusenet` as a child process, so sockets, config parsing, signals and exit codes are all production paths. Nothing here mocks the client or the server's protocol.

Features that exist today are in [features/](features/README.md); what has no journey is listed at its end. Do not call anything verified through this skill that the map does not list.

Requires, run from inside the repo or a worktree of it:

- `cargo`, `jq`, `shasum`, `lsof` and `cmp`.
- `curl` for the `serve` journeys.
- `python3` for the build freshness checks, loopback port selection, the link server of `serve-add` and `serve-passwords` (`python3 -I -m http.server`, started and stopped by the script), for the XML and SQLite reads of `serve-newznab-feed`, `serve-newznab-grab`, `serve-watch`, `serve-passwords`, `serve-dupes`, `serve-tier3`, `serve-tier3-process`, `series`, `movie-upgrades` and `numbering`, `upgrades` (`xml.etree.ElementTree` is the XML parser: `xmllint` is not needed), which use its standard library, and for the listener of `serve-tier3` that must see no connection, and for `serve-prowlarr-reads`, which reads the shape file of `crates/fusenet-server/tests/shapes/` with `tomllib` (Python 3.11 or later).
- Chrome (`google-chrome`, `chromium`) and Node 22 or later for `serve-ui`, `serve-settings`, `serve-search-grab` and `serve-connect-app`, which drive the UI in a headless browser and say SKIP without them.
- Docker for `serve-connect-app` and `serve-seerr` (`docker`, else `sudo -n docker`, or the command `DOCKER` names), which run Sonarr, Radarr and Lidarr, and Seerr, from images pinned by digest and say SKIP without Docker or when the images cannot be pulled.
- `fallocate`, `flock` and a writable `/dev/shm` for the disk hold of `serve-hold`, which says SKIP without them.
- `openssl` for the TLS doctor check, `serve-https` and `serve-seerr`.

No external PAR2 or RAR tool is needed or wanted: the journeys that unpack run `fusenet` with an empty `PATH`.

## Launch

```sh
[FIXTURE=<case>] [PAYLOAD="name:bytes ..."] .claude/skills/verify/scripts/launch.sh [--backup] [--serve [--serve-news [--serve-indexer] [--serve-tvmaze] [--serve-tmdb] [--serve-pushover]] [--serve-crash-points]] [--tls] [--slow BYTES_PER_SEC] [--missing ID] [--auth-fail] [--part-size BYTES] [--latency-ms MS]
```

`--backup` also starts a second server with the same files and no faults and lists it in the config as `priority = 1`; the fault flags then apply to the first server only. `$RUN/backup-stats` and `$BACKUP_PORT` belong to it.

`--serve` also starts `fusenet serve` on a free loopback port with no config file at all, so it makes its own on a first run. `$RUN/web/` is its data directory (config, database, log), `$RUN/web.out` and `$RUN/web.err` its output (the first holds the setup token), `$WEB_URL` and `$WEB_PORT` where it listens, `$RUN/web.pid` its process. The test server is the news server that the `serve` journeys give it through `/setup`.

`--serve-news` (with `--serve`) writes `$RUN/web/config.toml` before the server starts: `work_dir = $RUN/web-work`, `[downloads] complete_dir = $RUN/web-complete` (`$WEB_WORK` and `$WEB_COMPLETE` in `env.sh`; cleanup deletes both) and one `[[server]]` for the test server (`127.0.0.1`, its port, no TLS, the test user, four connections). `fusenet serve` adds the four keys and the categories `tv`, `movies` and `music` itself, so the engine runs from the first request and no `/setup` is needed. The full key is `api_key` in that file; the journeys send it as an app does. A `[[server]]` edit applies to the next job once the server reads the file again (`kill -HUP`, or `POST /native/v1/reload`; plan HP15, from M4), and a journey that wants a clean start restarts the server with `start_web` and `stop_web` from `scripts/common.sh`.

`--serve-indexer` (with `--serve-news`) also starts the fake Newznab indexer, `crates/fusenet-testserver/examples/serve-indexer.rs`, on a free loopback port: 8 episodes of `Show` that each download this run's post, listed in `$RUN/web/config.toml` as indexer 3 (`Fake`, `allow_private = true`, `grab_limit = 3`, its key `$INDEXER_KEY`). `$INDEXER_URL` and `$INDEXER_PORT` say where it listens, `$RUN/indexer.requests` has a line for each request it gets (`caps`, `search FUNCTION`, `download GUID`, then the path and query), `$INDEXER_FAULTS` is its faults file (an empty file means none; a line such as `--takedown tvdb81189s1e2:404` or `--rate-limit 60` takes effect within 100 ms), and `$RUN/indexer.pid` its process. Doctor checks it and cleanup stops it.

`--serve-tvmaze` (with `--serve --serve-news`) also starts the fake TVmaze, `crates/fusenet-testserver/examples/serve-tvmaze.rs`, on a free loopback port and writes `[series] metadata_url` at it into `$RUN/web/config.toml`: the show `Show` (premiered 2013, TheTVDB id 81189, which is the id of the fake indexer's episodes) with `S01E01` aired and `S01E02` due in 30 days. `$TVMAZE_URL` and `$TVMAZE_PORT` say where it listens, `$TVMAZE_REQUESTS` has a line for each request (the path and query, written every 100 ms: `indexer_synced "$TVMAZE_URL" "$TVMAZE_REQUESTS"` waits for the file to be current), and `$RUN/tvmaze.pid` its process. Doctor checks it and cleanup stops it.

`--serve-tmdb` (with `--serve --serve-news`) also starts the fake TMDB (`serve-tmdb.rs`) with `[movies] metadata_url` at it. It takes `$TMDB_KEY`, which is not in the config, and knows `Film` (id 603, 2020, out at home) and `Film Returns` (id 604, in cinemas since yesterday). `$TMDB_URL` and `$TMDB_PORT` say where it listens.

`--serve-pushover` (with `--serve --serve-news`) also starts the fake Pushover (`serve-pushover.rs`) with `[pushover] url` at it, so a destination added in the browser goes to the fake. It takes `$PUSHOVER_TOKEN` and `$PUSHOVER_USER`, and `$PUSHOVER_MESSAGES` has a line of JSON for each message. Doctor checks both and cleanup stops them.

`--serve-crash-points` (with `--serve`) also builds `fusenet` with `--features crash-points` into `$TARGET/crash-points` (`cargo build -p fusenet-cli --features crash-points --target-dir ...`, a few minutes the first time and a no-op after), runs that binary as `fusenet serve`, exports it as `$FUSENET` in `env.sh` (doctor and cleanup match `$FUSENET serve` by that variable), and starts the server with `FUSENET_TEST_TUNING=quick` (a probe of held servers comes after 1 s, not 30 s) and `FUSENET_BOOT_ID=boot-1`. `serve-restart` and `serve-hold` need this second build; the normal `target/debug/fusenet` is still built, and the other journeys use it.

It builds `fusenet` and the server, makes `target/verify-evidence/run-<time>-<pid>/`, writes the payload files into it (random ones, or a fixture's), starts `serve` in the background on a free port, writes the matching `post.nzb`, a `config.toml` (mode 600, pointing at the server, with `ca_file` when `--tls`) and `env.sh`, and prints `RUN=<dir>`. Ready means the server printed `listening 127.0.0.1:<port>`, which it does only after the socket is bound and, for `--tls`, the fixture certificate is loaded. Then run Doctor.

`PAYLOAD="name:bytes ..."` sets the served files (default `a.bin:300000 b.bin:150000 c.bin:12345`, three files, six segments at the default 100000 bytes per article). Credentials are fixed test values (`verify` / `verify-pw`).

`FIXTURE=<case>` serves the files of `fixtures/e2e/<case>/` instead (everything but `expected.sha256`, `password.txt` and `mapping.txt`): PAR2 sets, RAR volumes, obfuscated names. The case's `expected.sha256` becomes `$RUN/expected.sha256`; it lists the files the output must hold, under their real names, which for a RAR case are the unpacked files. `password.txt` and `mapping.txt`, when the case has them, are copied to `$RUN/`. Articles are 10000 bytes, which the damage tables in `fixtures/README.md` assume, unless `--part-size` says otherwise. `PAYLOAD` then adds random files to the case, and their hashes join `expected.sha256`. `ALSO_FIXTURE=<case>` adds that case's RAR volumes as a second set, renamed from `archive.*` to `subs.*` and without its PAR2 files, and its expected files join `expected.sha256`. `$RUN/env.sh` also holds `FIXTURE` and `PART_SIZE`.

The server numbers the payload files by their position in the byte-order sort of the payload directory (0-based) and calls article `part` (1-based) of file `index` `<index>.<part>@fusenet.test`. `scripts/common.sh` has `ids_of NAME`, `articles_of`, `fetched_of` and `asked_of`, which compute ids and read `$RUN/stats` from that rule; the journeys never write an id by hand except in the launch flags that name a missing article.

The server is `crates/fusenet-testserver/examples/serve.rs`, a thin `main` over the real `TestServer`. It is an example, not a `[[bin]]`: it never ships or installs, and the library stays unchanged. The tests' in-process rig (`crates/fusenet-cli/tests/support`) cannot run standalone. `launch.sh` forwards its flags to it, and a bad flag prints its usage.

Isolation: every launch gets its own port, work directory and run directory, so several runs can coexist. `launch.sh` moves the `target/verify-evidence/latest` symlink; with more than one run alive pass the run directory explicitly (`scripts/doctor.sh $RUN`) or `export RUN=...`. The server's counters (`$RUN/stats`) are cumulative from its start and refresh every 100 ms, so a journey never sleeps before reading them. `stats_idle [FILE...]` in `scripts/common.sh` waits until the file has been rewritten twice since the call and says no session is open, which is when a client that has ended has been counted in full (its logins, goodbye and BODY requests): use it before a baseline and before the counters after a client that ends. `stats_fresh` is the first half of it, for a server whose engine keeps sessions open, and `stats_quiet SECONDS` waits for the BODY counter to hold one value that long (a paused or held queue asks for nothing). `indexer_synced` does the same for the fake indexer: it sends one request of its own and waits for it in the request file, which the indexer writes after it has applied its faults file, so the file's counts and the faults are both current. A wait that times out records a `FAIL` line that names what did not happen. The file has `connections_opened`, `peak_connections`, `open_connections` (the sessions open when it was written), `auth_successes`, `quits`, `bodies` (the total), `peak_unanswered` (the most requests one session held unanswered at once) and one `body <message-id>=<count>` line for each article that was asked for.

## Doctor

```sh
.claude/skills/verify/scripts/doctor.sh [run-dir]
```

Read-only. Checks the server pid is alive and is our `serve` binary, that it owns the port, that `fusenet` and `serve` are current with all the inputs in their Cargo `.d` files, including embedded assets, that the NZB parses, the config is mode 600, and that the port speaks NNTP (a `200` greeting; over TLS, a handshake validated against `fixtures/nntp/tls/ca.pem`). Exit 1 means do not drive; run Cleanup and Launch again. The greeting probe opens one connection, so `connections_opened` in the stats is not a count of downloads; assert on `bodies` and `auth_successes`.

## Drive

Journey scripts, one per mapped feature, each ending in `RESULT: pass` or `RESULT: FAIL` and exit status 0 or 1:

| Script | Needs launch | Feature |
| --- | --- | --- |
| `scripts/clean-download.sh [run]` | `launch.sh` | [download-clean](features/download-clean.md), also [inspect](features/inspect.md) |
| `scripts/exit-codes.sh [run]` | `launch.sh --missing 0.2@fusenet.test` | [json-and-exit-codes](features/json-and-exit-codes.md) |
| `scripts/interrupt.sh [run]` | `PAYLOAD="big.bin:6000000" launch.sh --slow 800000 --part-size 100000` | [interrupt](features/interrupt.md) |
| `scripts/tls.sh [run]` | `launch.sh --tls` | [tls](features/tls.md) |
| `scripts/resume.sh [run]` | `PAYLOAD="big.bin:6000000" launch.sh --slow 800000 --part-size 100000` | [resume](features/resume.md) |
| `scripts/failover.sh [run]` | `PAYLOAD="a.bin:300000 b.bin:150000" launch.sh --backup --missing 0.2@fusenet.test --missing 1.1@fusenet.test` | [failover](features/failover.md) |
| `scripts/failover-auth.sh [run]` | `launch.sh --backup --auth-fail` | [failover](features/failover.md) |
| `scripts/rate-limit.sh [run]` | `PAYLOAD="big.bin:4194304" launch.sh --part-size 524288` | [rate-limit](features/rate-limit.md) |
| `scripts/repair.sh [run]` | `FIXTURE=dod2-repair launch.sh --missing 0.3@fusenet.test --missing 1.2@fusenet.test` | [repair](features/repair.md) |
| `scripts/lost-index.sh [run]` | `FIXTURE=dod4-stored-multivolume launch.sh --missing 0.1@fusenet.test --missing 2.3@fusenet.test` | [repair](features/repair.md) |
| `scripts/uncounted.sh [run]` | `FIXTURE=dod2-repair launch.sh --missing 0.3@fusenet.test` | [repair](features/repair.md) |
| `scripts/rename.sh [run]` | `FIXTURE=dod3-obfuscated launch.sh`, then again with `FIXTURE=dod3-obfuscated-rar` | [rename](features/rename.md) |
| `scripts/rename-lost-index.sh [run]` | `FIXTURE=dod3-obfuscated launch.sh --missing 4.1@fusenet.test` | [rename](features/rename.md) |
| `scripts/rename-lost-heads.sh [run]` | `FIXTURE=dod3-obfuscated-rar launch.sh --missing 1.1@fusenet.test --missing 5.1@fusenet.test` | [rename](features/rename.md) |
| `scripts/extract.sh [run]` | `FIXTURE=dod4-stored-multivolume launch.sh`, then `FIXTURE=dod9-rar5-compressed`, then `FIXTURE=dod9-rar4-solid` | [extract](features/extract.md) |
| `scripts/direct-unpack.sh [run]` | `FIXTURE=dod4-stored-multivolume launch.sh --slow 40000` | [direct-unpack](features/direct-unpack.md) |
| `scripts/direct-unpack-damaged.sh [run]` | `FIXTURE=dod4-stored-multivolume launch.sh --slow 40000 --missing 3.3@fusenet.test` | [direct-unpack](features/direct-unpack.md) |
| `scripts/direct-unpack-sets.sh [run]` | `FIXTURE=dod4-stored-multivolume ALSO_FIXTURE=dod9-rar5-compressed launch.sh --slow 40000` | [direct-unpack](features/direct-unpack.md) |
| `scripts/direct-unpack-sets-damaged.sh [run]` | `FIXTURE=dod4-stored-multivolume ALSO_FIXTURE=dod9-rar5-compressed launch.sh --slow 40000 --missing 3.3@fusenet.test` | [direct-unpack](features/direct-unpack.md) |
| `scripts/direct-unpack-obfuscated.sh [run]` | `FIXTURE=dod3-obfuscated-rar launch.sh --slow 40000` | [direct-unpack](features/direct-unpack.md) |
| `scripts/direct-unpack-obfuscated-damaged.sh [run]` | `FIXTURE=dod3-obfuscated-rar launch.sh --slow 40000 --missing 2.3@fusenet.test` | [direct-unpack](features/direct-unpack.md) |
| `scripts/archives.sh [run]` | `FIXTURE=archives launch.sh` (Linux with 7z and prlimit) | [archives](features/passthrough.md) |
| `scripts/passthrough.sh [run]` | `PAYLOAD="post.7z:300000 post.zip:150000 locked.7z:60000 locked.zip:60000 c.bin:12345" launch.sh` (needs `7z` and `zip`) | [passthrough](features/passthrough.md) |
| `scripts/password.sh [run]` | `FIXTURE=dod5-password-data launch.sh`, then again with `FIXTURE=dod5-password-headers` | [password](features/password.md) |
| `scripts/unrepairable.sh [run]` | `FIXTURE=dod2-repair PAYLOAD="tail.bin:800000" launch.sh --slow 2000000` plus `--missing 0.N@fusenet.test` for N from 1 to 15 | [unrepairable](features/unrepairable.md) |
| `scripts/config-check.sh [run]` | `launch.sh` | [config-check](features/config-check.md) |
| `scripts/config-check-auth.sh [run]` | `launch.sh --backup --auth-fail` | [config-check](features/config-check.md) |
| `scripts/pipeline.sh [run]` | `PAYLOAD="big.bin:8000000" launch.sh --latency-ms 100 --part-size 100000` | [pipeline](features/pipeline.md) |
| `scripts/serve-auth.sh [run]` | `launch.sh --serve` | [serve-auth](features/serve-auth.md) |
| `scripts/serve-https.sh [run]` | `launch.sh --serve` | [serve-https](features/serve-https.md) |
| `scripts/serve-add.sh [run]` | `launch.sh --serve --serve-news` | [serve-add](features/serve-add.md) |
| `scripts/serve-watch.sh [run]` | `launch.sh --serve --serve-news` | [serve-watch](features/serve-watch.md) |
| `scripts/serve-passwords.sh [run]` | `FIXTURE=dod5-password-data launch.sh --serve --serve-news`, then again with `FIXTURE=dod5-password-headers` | [serve-passwords](features/serve-passwords.md) |
| `scripts/serve-dupes.sh [run]` | `launch.sh --serve --serve-news` | [serve-dupes](features/serve-dupes.md) |
| `scripts/serve-history-handoff.sh [run]` | `FIXTURE=dod3-obfuscated-rar PAYLOAD="9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.mkv:2000000 9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.srt:30000" launch.sh --serve --serve-news --slow 150000` | [serve-history-handoff](features/serve-history-handoff.md) |
| `scripts/serve-restart.sh [run]` | `PAYLOAD="9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.bin:900000 9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.nfo:300000 c.bin:12345" launch.sh --serve --serve-news --serve-crash-points --slow 300000` | [serve-restart](features/serve-restart.md) |
| `scripts/serve-hold.sh [run]` | `launch.sh --serve --serve-news --serve-crash-points` | [serve-hold](features/serve-hold.md) |
| `scripts/serve-queue-control.sh [run]` | `PAYLOAD="a-big.bin:6000000 b-mid.bin:1000000 c-mid.bin:1000000" launch.sh --part-size 100000 --serve --serve-news --slow 300000` | [serve-queue-control](features/serve-queue-control.md) |
| `scripts/serve-queue-suspend.sh [run]` | `PAYLOAD="a-big.bin:60000000 b-mid.bin:1000000 c-mid.bin:1000000" launch.sh --part-size 100000 --serve --serve-news --slow 100000` | [serve-queue-control](features/serve-queue-control.md) |
| `scripts/serve-speedlimit.sh [run]` | `PAYLOAD="big.bin:40000000" launch.sh --part-size 50000 --serve --serve-news` | [serve-speedlimit](features/serve-speedlimit.md) |
| `scripts/serve-newznab-feed.sh [run]` | `launch.sh --serve --serve-news --serve-indexer` | [serve-newznab-feed](features/serve-newznab-feed.md) |
| `scripts/serve-newznab-grab.sh [run]` | `launch.sh --serve --serve-news --serve-indexer` | [serve-newznab-grab](features/serve-newznab-grab.md) |
| `scripts/serve-newznab-aggregate.sh [run]` | `launch.sh --serve --serve-news --serve-indexer` (the journey starts two more indexers) | [serve-newznab-aggregate](features/serve-newznab-aggregate.md) |
| `scripts/serve-api-search.sh [run]` | `launch.sh --serve --serve-news --serve-indexer` | [serve-api-search](features/serve-api-search.md) |
| `scripts/serve-ui.sh [run]` | `PAYLOAD="a-big.bin:6000000 b-mid.bin:1000000 c-mid.bin:1000000" launch.sh --part-size 100000 --serve --serve-news --slow 100000` | [serve-ui](features/serve-ui.md) |
| `scripts/serve-search-grab.sh [run]` | `PAYLOAD="a.bin:2000000" launch.sh --part-size 100000 --serve --serve-news --serve-indexer --slow 100000` (the journey starts two more indexers) | [serve-search-grab](features/serve-search-grab.md) |
| `scripts/serve-settings.sh [run]` | `launch.sh --serve --serve-news` | [serve-settings](features/serve-settings.md) |
| `scripts/serve-tier2.sh [run]` | `launch.sh --serve --serve-news` | [serve-tier2](features/serve-tier2.md) |
| `scripts/serve-tier3.sh [run]` | `launch.sh --serve --serve-news` | [serve-tier3](features/serve-tier3.md) |
| `scripts/serve-tier3-process.sh [run]` | `PAYLOAD="big.bin:3000000" launch.sh --serve --serve-news --slow 150000` | [serve-tier3](features/serve-tier3.md) |
| `scripts/serve-scripts.sh [run]` | `launch.sh --serve --serve-news` | [serve-scripts](features/serve-scripts.md) |
| `scripts/serve-prowlarr-reads.sh [run]` | `launch.sh --serve --serve-news --serve-indexer` | [serve-prowlarr-reads](features/serve-prowlarr-reads.md) |
| `scripts/serve-connect-app.sh [run]` | `FIXTURE=sonarr-import-video launch.sh --serve --serve-news --serve-indexer` (the journey starts Sonarr, Radarr and Lidarr in Docker, and three more indexers) | [serve-connect-app](features/serve-connect-app.md) |
| `scripts/serve-seerr.sh [run]` | `PAYLOAD="film.mkv:3000000 one.mkv:200000 two.mkv:210000 three.mkv:220000 four.mkv:230000" launch.sh --serve --serve-news --serve-indexer --serve-tvmaze --serve-tmdb` (the journey starts Seerr in Docker, and an indexer, a TVmaze and a TMDB of its own) | [serve-seerr](features/serve-seerr.md) |
| `scripts/serve-import.sh [run]` | `launch.sh --serve` | [serve-import](features/serve-import.md) |
| `scripts/calendar.sh [run]` | `launch.sh --serve --serve-news --serve-tvmaze` | [calendar](features/calendar.md) |
| `scripts/notifications.sh [run]` | `PAYLOAD="Show.S01E01.1080p.WEB.h264-FUSE.mkv:300000" launch.sh --serve --serve-news --serve-indexer --serve-tvmaze --serve-pushover` | [notifications](features/notifications.md) |
| `scripts/movie-upgrades.sh [run]` | `PAYLOAD="a.720p.mkv:200000 b.1080p.mkv:300000 c.1080p.mkv:310000" launch.sh --serve --serve-news --serve-tmdb --serve-pushover` (the journey starts its indexers) | [movies](features/movies.md) |
| `scripts/movies.sh [run]` | `PAYLOAD="Film.2020.1080p.WEB-DL.H264-FUSE.mkv:300000" launch.sh --serve --serve-news --serve-tmdb` (the journey starts an indexer) | [movies](features/movies.md) |
| `scripts/series.sh [run]` | `PAYLOAD="Show.S01E01.1080p.WEB.h264-FUSE.mkv:300000" launch.sh --serve --serve-news --serve-indexer --serve-tvmaze` | [series](features/series.md) |
| `scripts/manual-import.sh [run]` | `PAYLOAD="Show.S01E07.mkv:300000 Show.S01E08.mp4:250000 Show.S01E07.es.srt:1024 Show.S01E08.en.forced.srt:2048" launch.sh --serve --serve-news --serve-indexer --serve-tvmaze` | [series](features/series.md) |
| `scripts/numbering.sh [run]` | `PAYLOAD="desk.mkv:200000 kitchen.mkv:300000 tea.mkv:250000 wrong.mkv:100000" launch.sh --serve --serve-news --serve-indexer --serve-tvmaze` | [numbering](features/numbering.md) |
| `scripts/upgrades.sh [run]` | `PAYLOAD="a.720p.mkv:200000 b.1080p.mkv:300000 c.1080p.mkv:310000" launch.sh --serve --serve-news --serve-indexer --serve-tvmaze` | [upgrades](features/upgrades.md) |

`scripts/all.sh [script.sh ...]` runs every row above, four at a time or `JOBS` of them (launch, doctor, journey, cleanup), and ends with a table of assertion counts; with names, only those scripts. It is the executable form of the table: change both together.

Helpers: `scripts/capture.sh <label> -- <command...>` runs one command and records `command.txt`, `stdout.txt`, `stderr.txt`, `exit-code.txt` under `$RUN/evidence/<label>/` (it always exits 0; read the exit code file). `scripts/reset.sh [run]` empties `work/` and `out/`: a failed or interrupted job leaves its work directory, and the next download of the same NZB resumes from it. Every journey script resets first so that it starts cold.

For anything the scripts do not cover, `. $RUN/env.sh` gives `$FUSENET`, `$CONFIG`, `$NZB`, `$PORT`, then use `capture.sh`. Source `env.sh` rather than copying paths.

## Evidence

Everything lands under `target/verify-evidence/run-*/` (gitignored, outside any `cleanup`). Per run: `expected.sha256` (hashes of the files the output must hold), `post.nzb`, `config.toml`, `server.out`, `server.err`, `stats`, and `evidence/<label>/` with the command, stdout, stderr, exit code and `result.txt` (one PASS or FAIL line per assertion). `cargo clean` deletes `target/`, so copy a run elsewhere if the proof must outlive a clean.

Proof standards:

- Drive the real binary with a config file, as a user does. Do not call engine APIs or edit the output directory by hand.
- Capture the command, the full stdout and stderr, and the exit code, not just the last line.
- Check the side effects: bytes on disk compared by SHA-256 with what the server was given, the work directory left behind or removed, and the server's own counters (`bodies`, `auth_successes`) against what the client reports.
- The server is a real NNTP server, not a mock. Faults (`--missing`, `--slow`, `--auth-fail`) are the server's own scripted behaviour. Break the client's config (wrong password, dead port, no CA) rather than faking a failure.
- Every expectation describes what the product does today. When the product changes on purpose, update the journey and its feature file with `/maintain-verification-skill`; never loosen a check so a regression passes.
- A journey whose precondition is unmet (a launch without its fixture or its `--missing` flags) fails on the checks that need it. That is the harness saying so; relaunch rather than edit the check.

## Cleanup

```sh
.claude/skills/verify/scripts/cleanup.sh [run-dir]
```

Stops the server this run started, the backup if there is one, the fake indexer and TVmaze, and `fusenet serve` if `--serve` started it (only if the pid still belongs to our `serve` binary or our `fusenet serve`; never by name; a journey that restarts the server leaves `web.pid` at the live one) and deletes the scratch state (`payload/`, `work/`, `out/`, and `web-work/` and `web-complete/`, the folders of `fusenet serve`). Evidence stays. Safe to run twice. Run it after every attempt, including failed ones, so no server or port is stranded. Afterwards `ls $RUN/evidence` should still list the proof.
