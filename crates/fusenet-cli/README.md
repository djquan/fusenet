# fusenet-cli

The `fusenet` command. It reads a TOML config file, hands an NZB to the [`fusenet`](../fusenet/README.md) engine, and reports what happens as text or as JSON lines. It holds no download logic of its own. The [top-level README](../../README.md) has the quick start; this page is the reference.

## Commands

| Command | What it does |
| --- | --- |
| `fusenet download <FILE>` | Downloads the post, verifies and repairs it with PAR2, and unpacks its RAR sets into `<output>/<job name>/` |
| `fusenet inspect <FILE>` | Prints the NZB's files, sizes, PAR2 blocks, groups and warnings. It does not connect to anything |
| `fusenet backup verify <directory> [--json]` | Checks a completed directory backup offline. See [Backup verification](#backup-verification). |
| `fusenet config check` | Connects and logs in to each configured server and says what each answered. A server with no login in the file is asked whether it wants one. Exits 0 when every server can be used, 3 when one cannot |
| `fusenet serve` | Runs the web server of [`fusenet-server`](../fusenet-server/README.md) until SIGTERM or SIGINT stops it. See [`fusenet serve`](#fusenet-serve) |
| `fusenet auth set-password`, `fusenet auth rotate-key` | Change the web server's UI password or one of its API keys from a shell, and ask a running server to reload. See [`fusenet auth`](#fusenet-auth) |
| `fusenet import sabnzbd <ini>`, `fusenet import prowlarr <backup>` | Bring the servers, categories, keys, indexers and apps of SABnzbd and Prowlarr into the config file, and ask a running server to reload. See [`fusenet import`](#fusenet-import) |
| `fusenet health` | Asks the running web server for `/ping` and exits 0 only if it answers 200. A container's health check runs it. See [`fusenet health`](#fusenet-health) |

`-v` logs what the engine does to stderr: once for info, twice for debug, three times for trace. `--help` on any command lists its flags.

### `fusenet download` flags

| Flag | Effect |
| --- | --- |
| `-o, --output <DIR>` | The directory the job's own directory is made in. Default: the current directory |
| `--password <PW>` | The archive password. The NZB's `password` metas, then a `{{password}}` in its file name, are tried after it |
| `--config <FILE>` | The config file to read instead of the default |
| `--unpack-archives` | Enable [extended unpacking](#extended-unpacking) for this download |
| `--no-unpack` | Verify and repair, but leave archives packed |
| `--download-only` | Fetch every file, PAR2 recovery volumes included, and stop. Nothing is verified, repaired or unpacked |
| `--no-direct-unpack` | Unpack only after the download, not while the last volumes arrive |
| `--keep` | Keep the PAR2 files and the unpacked archive volumes in the output |
| `--rate <RATE>` | Limit the download speed, for example `50MB/s`. Overrides `rate_limit` |
| `--json` | Print one JSON event per line on stdout instead of a progress bar |

`--no-unpack` and `--download-only` cannot be used together. The job name comes from the NZB's `title` meta, then from the NZB's file name without `.nzb` and without a `{{password}}`.

## `fusenet serve`

```text
fusenet serve [--config FILE] [--listen ADDRESS] [--umask OCTAL] [-v | -vv]
```

The config file is found as for `fusenet download`, and a file that does not exist is made, with its keys and `[web] listen`. `--listen` binds that address instead of `[web] listen`, and a first run writes it into the file it makes; it is not stored in a file that exists. Its port cannot be 0, as in the file: a usage error (exit 2) names the address and says why. The server records the address it bound next to its pid in `fusenet.lock`, so `fusenet auth` finds it. The server logs to stderr and to `logs/fusenet.log` in the data directory (the config file's directory, or `[web] data_dir`): info by default, debug (a line for each request) with `-v`, trace with `-vv`. Secrets are replaced by `***` in every log line. Its own `-v` is not the other commands': the CLI's logger is not started for `serve`. `--umask` sets the process umask before anything is made, in octal up to 777 (`002` leaves finished folders and files writable by the group), for a container, which cannot set one; the data directory and its files keep their private modes (700 and 600) under any mask.

While no password is set it prints, on stdout and in the log, a line with the URL of `/setup` and a line `fusenet: setup token: <32 hex characters>`. SIGTERM and SIGINT stop it (the requests in flight are answered for up to 3 seconds, then 8 seconds for the engine; a second signal exits at once), and SIGHUP reads the config file again. The SABnzbd API's `shutdown` asks for the same stop, and so do `restart` and `restart_repair`, which end the process with exit 75 so that a supervisor starts it again: `Restart=on-failure` in systemd, `restart: on-failure`, `unless-stopped` or `always` in Docker. fusenet never starts itself, so with no supervisor a restart is the end of the process. The answer to each of the three is sent in full before the stop begins.

| Exit | `error` | Meaning |
| --- | --- | --- |
| 0 | | Stopped by SIGTERM or SIGINT, or by the API's `shutdown` |
| 75 | | Stopped by the API's `restart` or `restart_repair`, which asks a supervisor to start it again. The stop is the graceful one, so the next start finds a clean exit and the jobs it interrupted still `active` |
| 2 | `config` | The config file is invalid, or cannot be made (the message names the path and the three ways to choose another) |
| 2 | `data_dir_in_use` | Another `fusenet serve` has the data directory; the message names its pid |
| 7 | `listen` | The address is taken or not this machine's |
| 7 | `io` | The database, the data directory or the log cannot be opened |

## `fusenet auth`

```text
fusenet auth set-password [--config FILE]       # the password on standard input
fusenet auth rotate-key [api|nzb|feed] [--config FILE]
```

`set-password` reads one line from standard input, or at a terminal asks twice with the echo off (it uses `stty`). The password needs 8 characters. `rotate-key` makes a new random key for the full key (`api`, the default), the NZB key or the feed key, and prints it on stdout. Both write the config file as the server's config writer does (a file that cannot be replaced puts the value in `secrets.toml`), make the file with its keys if it does not exist, and then ask a running server to reload with `POST /native/v1/reload` and the full key. A server runs when it holds the data directory (a shared `flock` on `fusenet.running` there, which the command tests with an exclusive one for a moment), and is asked at the address it recorded in `fusenet.lock`, never at `[web] listen`, so the key goes to no other program on that port. With no server running they say so, send nothing, and the server notices the change when it starts: every session ends. A server that answers and does not reload makes them exit 7 (`reload_refused`, `reload_failed`) after saving the change.

## `fusenet import`

```text
fusenet import sabnzbd <sabnzbd.ini> [--config FILE] [--dry-run] [--replace]
fusenet import prowlarr <backup.zip or folder> [--config FILE] [--dry-run] [--replace]
```

The reading, the comparing and the writing are [`fusenet-import`](../fusenet-import/README.md); this command is the flags, the words, and the reload. It prints what is imported and what is not, each with its reason, and no key or password. `--dry-run` writes nothing and makes no file or folder. A config file that does not exist is made, as a first run makes it, with the keys the import did not bring. What the config already holds with other values is left alone and listed until `--replace` says to use the imported values. When the file changed and the server runs, it is asked to read it again with the key it knew before (`POST /native/v1/reload`), as `fusenet auth` does. An unreadable or hostile source is exit 2 with the reason, and writes nothing. The names of the failures, `import_source` and `config`, are in `tests/messages.txt`.

## Backup verification

Run `fusenet backup verify <directory> [--json]` against a stationary manual or daily
copy. See [Make and check a backup](../../docs/library-and-automation.md#make-and-check-a-backup)
for the checks, limitations and restore procedure. Each TOML file must be at most 16 MiB.
A directory with an unfinished marker or SQLite side files fails the check.

On success the command exits 0. JSON includes `valid`, `schema`, `queued_nzbs` (distinct
files) and `secrets` (whether a local secrets file was present). On failure it exits 2
and returns `valid: false`, `exit_code`, `message` and an `error` of `incomplete`, `settings`,
`database`, `newer_schema` or `queue`. The report contains no saved settings or job names.

## `fusenet health`

```text
fusenet health [--config FILE]
```

Reads the config file (it does not make one; a missing file is exit 2), finds where the server listens (the address the running server recorded in `fusenet.lock`, else `[web] listen`, else `0.0.0.0:7272`, reached on the loopback address), and asks it for `GET {url_base}/ping`. It prints `fusenet: the server at ADDRESS answered /ping` and exits 0 on a 200. Otherwise it exits 7, and says `no server answers at ADDRESS` or `the server at ADDRESS answered /ping with HTTP STATUS`. A server that has its own certificate is asked in TLS and trusted if it presents the first certificate of `tls_cert_file`, as `fusenet auth` does. The distroless image runs it as its `HEALTHCHECK`, because it has no shell or `curl`.

## Config file

The file is `--config` if given, else `$FUSENET_CONFIG`, else `$XDG_CONFIG_HOME/fusenet/config.toml`, or `~/.config/fusenet/config.toml` when `XDG_CONFIG_HOME` is not set. An unknown key is an error, so a typo cannot turn a setting off without a word. The parser is [`fusenet-config`](../fusenet-config/README.md), which `fusenet serve` reads the same file with, so a file written for the server is read here too: its `[web]`, `[downloads]`, `[[category]]`, `[[indexer]]` and `[[app]]` tables are checked and otherwise ignored. That README lists every key. These are the ones `fusenet download` uses.

| Key | Default | Meaning |
| --- | --- | --- |
| `work_dir` | `$XDG_STATE_HOME/fusenet/work`, else `~/.local/state/fusenet/work` | Where jobs in progress live, one directory each. `~` means the home directory |
| `rate_limit` | none | Download speed limit, counted in bytes read from the servers |
| `[[server]]` | at least one enabled, at most 16 | One table per news server |
| `name` | `host` | A label. Two explicit names may not match, ignoring case |
| `enabled` | `true` | A disabled server stays in the file and is not used. `config check` skips it and numbers the others by their place in the file |
| `host` | required | DNS name or IP address. With TLS, also the name the certificate must match |
| `port` | 563 with TLS, 119 without | |
| `tls` | `true` | Implicit TLS. STARTTLS is not supported |
| `username` | none | Needs `password`, `password_env` or `password_file` |
| `password` | none | A quoted string. If the file holds one and other users can read it, fusenet warns you to `chmod 600` it. Set one of `password`, `password_env` and `password_file`, not two |
| `password_env` | none | The name of an environment variable that holds the password |
| `password_file` | none | A file that holds only the password, with or without a newline at its end. A relative path is relative to the config file |
| `connections` | 10 | Connections to open to this server. At least 1 |
| `priority` | 0 | 0 is a primary server. A server with a higher number is asked only for articles that every server with a lower number lacks, or when those servers cannot be reached. Servers with the same number share the work |
| `pipeline_depth` | 1 | `BODY` requests in flight per connection, 1 to 64. Raise it for a distant server |
| `ca_file` | the platform's trusted roots | A PEM file of CA certificates that replaces the platform's roots for this server. A relative path is relative to the config file. Needs `tls = true` |

Rates are written like `50MB/s`, `1.5 MiB/s`, `800k` or `1000000`. KB, MB and GB are powers of 1000; KiB, MiB and GiB are powers of 1024. A bare number is bytes per second. A lowercase `b` means bits and is refused with the rate in bytes, because `100Mbps` read as bytes would be 8 times the rate you meant.

## JSON events

With `--json`, `fusenet download` prints one JSON object per line on stdout, and anything meant for a person goes to stderr. Each object's `event` field is one of:

`job`, `state`, `resumed`, `warning`, `server_unavailable`, `segment_missing`, `file_renamed`, `direct_unpack_started`, `direct_unpack_discarded`, `repair_planned`, `progress`, and last, exactly one `completed` or `failed`.

A `state` event has `from` and `to`. A `progress` event carries `stage_fraction` while verifying, repairing or extracting runs. `failed` has `error` (a machine-readable name), `message`, an optional `hint`, and `exit_code`, which is the process's exit status. `fusenet config check --json` prints one `server` event per server, then one `checked` event.

The event names are in `crates/fusenet-cli/src/download.rs` and `crates/fusenet-cli/src/check.rs`. [`json-and-exit-codes.md`](../../.claude/skills/verify/features/json-and-exit-codes.md) shows real event streams.

## Exit codes

From `crates/fusenet-cli/src/exit.rs`:

| Code | `error` in `failed` | Meaning |
| --- | --- | --- |
| 0 | | The job completed. With `--no-unpack` or the default mode, the files verify, whatever had to be repaired |
| 1 | `internal` | A bug in fusenet. Run again with `-vv` and report the output |
| 2 | `usage`, `config`, `invalid_nzb`, `nothing_to_download`, `output_exists`, `work_dir_mismatch`, `work_dir_in_use` | Bad arguments, a bad config file or NZB, or an output directory that is not empty. fusenet never overwrites |
| 3 | `server_failure` | No server could be used: unreachable, login refused, TLS failed. Also a server that let the job in and then failed to deliver the articles it needed, so that the post would otherwise read as incomplete. `config check` also exits 3 when a server is unusable |
| 4 | `incomplete`, `damaged`, `unrepairable`, `repair_failed`, `extract_failed` | Articles are missing and PAR2 cannot cover them, or repair or extraction failed. The files stay in the work directory. With `--download-only`, a job that lacks segments still writes its files and ends with `completed` and exit 4 |
| 5 | `password_required`, `wrong_password` | The archive needs a password, or none of the passwords tried worked |
| 6 | `unsupported_archive` | The RAR set uses something fusenet cannot unpack, such as a symbolic link or an encrypted multi-volume RAR 4 set |
| 7 | `io`, `disk_full` | A file system error, or not enough free space for the job |
| 75 | | `fusenet serve` only: it stopped because the SABnzbd API asked for a restart, and expects a supervisor to start it again. Not a failure |
| 130 | `interrupted` | Ctrl-C. Run the same command again to resume |

Every failure message, with its exit code and hint, is pinned in [`tests/messages.txt`](tests/messages.txt).

## Tests

The tests in `tests/` run the real `fusenet` binary as a child process against `fusenet-testserver`, with outputs compared by SHA-256:

- `dod.rs` covers the project's nine definition-of-done items, one test or more each, with the post-processing fixtures in `fixtures/e2e/`.
- `exit_codes.rs`, `config_check.rs`, `download.rs`, `failover.rs`, `resume.rs`, `direct.rs`, `passthrough.rs` and `inspect.rs` cover one area each.
- `import.rs` runs `fusenet import` on the real files of `fixtures/import/` (a SABnzbd 4.5.4 `sabnzbd.ini` and a Prowlarr 3.1.0.5799 backup) and compares the config it writes field by field: a dry run writes nothing, a second import changes nothing, what the config holds is left alone until `--replace`, a hostile zip is refused, no secret is printed, and a running server reloads and uses the imported keys, login and categories.
- `serve.rs`, `serve_auth.rs`, `serve_limits.rs` and `serve_secrets.rs` run `fusenet serve` as a child process (`tests/support/serve.rs` starts it and sends requests from a chosen source address).
- `serve.rs` is the first run (which also reads the engine and the categories through the SABnzbd API), the lock, the stop and the reload.
- `serve_auth.rs` is who gets in: key levels, the `Host` list, `local_bypass`, `external` and trusted proxies, the login and its limits, the cross-origin check and `fusenet auth`.
- `serve_tls.rs` is the server's own HTTPS (`tls_cert_file`, `tls_key_file`): the chain it sends, ALPN, a cleartext request, the `Secure` cookie, `fusenet auth` over TLS and each file that cannot be used. `serve_health.rs` is `fusenet health` against a running, a stopped and a half-working server.
- `serve_limits.rs` is 2,000 idle sockets, 32 connections from one address, and the body limits.
- `serve_secrets.rs` searches every response, the log, the process output and the database for every secret, and lets only the full key read `api_key`, `nzb_key` and `feed_key`, through `get_config` and `fullstatus`.
- `sab_conformance.rs` sends recorded SABnzbd requests to a real server and compares each answer with its recording, by the harness of `crates/fusenet-server/tests/support` and the deviations in `crates/fusenet-server/tests/sab-deviations.toml`: M2's 28 (answered from the settings; 19 match and 9 deviate), M3's 55 that add a job or list the queue or the history (against jobs made through the same API: completed, failed, archived, downloading, waiting at each priority, a link tried again; 54 match and 1 deviates), M3's 23 Tier 1 actions (each acts on a job made for it; 20 match and 3 deviate, the bulk words `all`, `failed` and `completed`), M5's 5 (the speed limit, the timed pause and `server_stats`; all match), and M9's 27 (the Tier 2 modes: the edits of the queue and of a job, `retry`, `get_files`, `addlocalfile`, `set_config` and the rest, each acting on a job or a file made for it; 26 match and 1 deviates, `set_config_server`). `sab_conformance_m11.rs` replays the twelve of Tier 3 against the binary, `shutdown` on a server of its own and `browse` on a folder it makes, and none deviates.
- `serve_add.rs` adds jobs through a server with no news server: uploads (the `name` and `nzbfile` parts, gzip, the parameters, a file that is no NZB, numbered folders, 8 at once, a restart), links served by a real listener (an empty POST as Prowlarr sends it, a form body as Mylar sends it, a slow link that shows a Grabbing slot, a 404, a page that is no NZB, a server that asks for a wait), the NZB key refused every spelling of this machine with the listener never connected to, and the queue and the history as Sonarr reads them.
- `serve_categories.rs` is what a category gives a job: its `pp` and `priority`, `*`'s where it says nothing, `default_pp` and Normal where `*` says nothing too, what a client sends over all of them, the category an NZB names, and the grabbing slot of a link.
- `serve_dupes.rs` is `no_dupes` with a news server behind it: each policy against a duplicate of a queued job and of a completed one, by content, by name in another case and by both, a failed, a deleted and an archived job, a Force job, sixteen identical adds at once, a link whose NZB turns out to be a duplicate, and the series key in history.
- `serve_passwords.rs` unpacks the `dod5-password-data` and `dod5-password-headers` posts through every form of a password (the parameter, `{{pw}}`, `name / pw`, `name/pw`, `name password=pw`, in `nzbname` or in the file's name), a job with a wrong password and a right one in either order, no right one, and a link whose Content-Disposition or path carries `{{pw}}`.
- `serve_watch.rs` runs the watched folder at the plan's real clock with a news server behind it (10 to 30 s each): a dropped file is still there and no job exists after 4 s, then it is a `watched` job moved to `added/` whose job completes, a second drop of the name does not overwrite the first copy, a copy that goes on for nine seconds is not taken early, names that are gzip, upper case, odd, long and not NZBs, and a file that is no NZB.
- `serve_control.rs` is pause, resume, delete and priority of the queue and the history delete with their recorded answers, and that only the full key may change the queue.
- `sonarr_slice.rs` plays Sonarr, Radarr and Lidarr from their source (`tests/support/arr.rs`): the client test, an `addfile` with `cat` and `priority=-100`, polls of the queue and the history decoded as Json.NET would decode them, the import rule, the files of `expected.sha256` in the folder, and the removal.
- `serve_clients.rs` sends the corpus requests of Prowlarr and NZBHydra2 (`fusenet-server/tests/client-requests/`) to the server with a news server behind it, and the jobs download.
- `sab_clients_dashboards.rs`, `sab_clients_exporters.rs`, `sab_clients_managers.rs` and `sab_clients_lunasea.rs` are the contract tests of the Tier 2 client families, each request shaped as the client's source sends it (`tests/support/clients.rs` has the server with a job in every state and the readers of the strings clients parse). Dashboards: Home Assistant (JSON on every reply, no top-level `status: false`, `queue.version`, `have_warnings` a string, the history sizes with a unit letter), Homepage (`/api/`, `speed` as `<number> <unit>`), Homarr (a wrong key is not 2xx, the Zod types), Organizr, Dashy's `/sabnzbd/api`, Heimdall and nzb360. Exporters: Notifiarr's quoted fields and units, exportarr's string-except-bools rule, and `server_stats`. Managers: Mylar3 (keyless `version`, the key read back, `addurl` in a form body, `nzo_ids` polls), LazyLibrarian, Medusa and SickChill (the 403 texts, `addfile` with the parameters in the body or the query), Headphones and CouchPotato (`nzbfile`, the version split on dots). LunaSea's Dart types and its writes.
- `serve_jobs.rs` is a job added before any news server exists and finished when one is added with no restart, the deletion of a failed job with its files, and a name an archived row holds.
- `serve_holds.rs` needs `--features crash-points` and is empty without it: a server that refuses the login, drops every body or closes every session holds the queue and releases it (a refused login is tried again by neither a job nor a probe, a save of another server costs it no login, a Test of the server or a save of the right password releases it, also while the probe that judges a job's end is out), a job larger than the disk is held and goes on when the room returns, and after a power loss every job is fetched again, a job a user pause suspended included, which loses its files and its progress and keeps its pause.
- `serve_suspend.rs` is the queue of M4 through the SABnzbd API: a pause of the active job suspends it and the next job runs, and resumed it fetches again at most the articles in flight; a higher priority takes the slot (with `--features crash-points`, for the quick clock); a `Force` job runs under the queue's pause; and a pause during a repair's recovery fetch is only a flag and the job finishes by itself.
- `serve_servers.rs` (`--features crash-points`) edits the `[[server]]` of a running server whose queue is held by a refused login, reloads, and the job completes with no restart. A backup that refused the login is left out of jobs until a Test of it passes.
- `serve_speedlimit.rs` sets a speed limit through the API in percent, in bytes and off, and holds the news server's own byte count to it within two seconds of each change, with the timed pause and `pause_int`.
- `serve_post.rs` is an obfuscated post named for its folder and `[downloads] permissions` on the folder and every file, and a reload changing the mode of the next job.
- `serve_watchdog.rs` is a `download_free` above the room pausing downloading with a warning and lowering it letting the job go on.
- `serve_config_edit.rs` and `serve_config_misc.rs` are `set_config` and `del_config` through the binary on a settings file full of comments, the categories in the first and the misc keywords (`no_dupes`, `history_retention*`, `download_free`, `bandwidth_max`, `default_pp`) in the second: each change writes its own lines and no others, a refusal leaves the file byte for byte, a name in another case is the category that is there, a restart keeps an edit, a file changed behind the server's back is refused until it is read again, 32 edits at once all land, the next add and the next limit use the change, and no refused value is in an answer or the log.
- `serve_job_edit.rs` and `serve_queue_edit.rs` are the edits of Tier 2 through the binary, on jobs that wait for a news server: one job in the first (`rename`, `change_cat`, `change_opts`, `change_complete_action`; the folder follows a name or a category only until the engine begins the job) and the queue as a whole in the second (`sort`, `switch`, `purge`); each reads the change back through `mode=queue` and `mode=history`, as an app does, and the NZB key is refused by every mode.
- `serve_addlocalfile.rs` is `mode=addlocalfile` through the binary: a local NZB downloads and stays untouched, the options of an upload apply, only the full key adds, twelve kinds of refused path answer the same bytes and none is named by the answer, the log or a warning row, and a folder swapped for a link under 300 requests never adds the outside file.
- `serve_metrics.rs` is `/metrics` through the binary: the content type, the three ways of sending the full key and 401 with no body for the NZB key, the feed key, a wrong key and none, a `url_base`, every series at zero before a job, the news server's own byte and article counts after a real job, a job downloading with a speed and a pause, a server and an indexer named with a quote, a backslash and a newline that looks like a metric line, no key, password or path in the text, and twenty scrapes at once.
- `serve_stats.rs` is `server_stats` and the sizes of the history header against the news server's own byte count, across a suspended and resumed job, two servers and a restart.
- `serve_scripts.rs` is post-processing scripts (M11): `get_scripts` over a real `scripts_dir`, `change_script` with a listed name and every refused one, an add's and a category's script, a category's script running on a finished job with SABnzbd's arguments and no key, password or server variable in its environment, and a script that exits 2 or hangs failing the job for the app to see.
- `serve_files_warnings.rs` is `get_files`, `get_scripts`, `translate` and `warnings`: the files of a queued, a completed and a missing job (and ids that a restart keeps), the warnings a server wrote down and what `name=clear` leaves.
- `serve_retry.rs` is `retry`, `retry_all` and `history` `mark_as_completed` with a news server and a link server behind it: a failed download, a failed fetch and a duplicate retried under a new id, what is not a failure, an NZB that is gone, and a failed job taken off the failed list with its work directory.
- `serve_retention.rs` is `history_retention` as jobs end and as the file is edited.
- `serve_xml.rs` is `output=xml` through the binary: the bytes and headers of an XML answer, the modes that read the store, the three modes whose `{"status":true}` is `<status>` and the others, names and text from a hostile server, category and job name, and the 138 requests of the replays asked in JSON and in XML with the XML held to the JSON by a reader written from `api.py`.
- `serve_keys.rs`, `serve_test_server.rs`, `serve_backup.rs` and `serve_inert.rs` are the Tier 3 modes of [keys, server tests, backups and the inert modes](../fusenet-server/docs/sabnzbd-tier3.md#keys-server-tests-backups-and-the-modes-that-answer-empty) through the binary: a rotation that opens the API with the new key and refuses the old, ends sessions and keeps a key from a variable or a file, thirty at once, and no key in the log at trace level; `test_server` against a real NNTP server and real listeners, with every kind of failure, every address class refused before anything connects, at most 15 seconds and two at once; a backup's directory, files and modes; and the inert modes' bytes and headers, with no connection, no script and no token in the log.
- `serve_process.rs`, `serve_showlog.rs` and `serve_browse.rs` are the last Tier 3 modes ([the stop, the log and the folders of the machine](../fusenet-server/docs/sabnzbd-tier3.md#the-stop-the-log-and-the-folders-of-the-machine)) through the binary. `serve_process.rs` asks for `shutdown`, `restart` and `restart_repair` with a job half downloaded and reads the answer to its end, the exit code (0 and 75), the clean-exit flag, the job still `active` and finished by the next start, a second stop during the first, a SIGTERM during a requested stop (143) and the grace a request that never ends is given. `serve_showlog.rs` is the proof of HP21 for `showlog` (every secret set to a known value, written into the log, and searched for in the answer), the setup token, the 4 MiB bound and `purge_log_files` on a real log directory. `serve_browse.rs` lists real trees on the wire and holds the cut at 5,000 and that `local_roots` does not govern it.
- `serve_aggregate.rs`, `serve_search.rs` and `serve_grab.rs` run the server with up to three fake indexers behind it (`tests/support/fleet.rs`): the aggregate feed at `/newznab/api` and `/api?t=` (the union of the caps, Sonarr's test sequence, the RSS rule that reaches every indexer, the best copy of one post that two indexers list, HP10's paging test over a dense and two sparse indexers with the pages each was asked for, who may ask, an indexer that fails, the caches), `GET /api/v1/search` (each field of Prowlarr's `ReleaseResource`, `indexerIds`, `type` and the page), and the grab at `POST /api/v1/search` and `/search/bulk` (a job that completes with its history row naming the release, the category of each kind of Newznab number, and each way a grab is refused).
- `serve_prowlarr_system.rs`, `serve_prowlarr_indexers.rs`, `serve_prowlarr_events.rs`, `serve_prowlarr_testall.rs`, `serve_prowlarr_shapes.rs` and `serve_prowlarr_clients.rs` run the server with fake indexers behind it and read Prowlarr's Tier 2 (M9): the meta row, `/ping`, `system/status` and `tag`; `indexer`, its caps, `indexer/categories`, `indexerstatus` and `health` while an indexer works, is backed off, is refused, and after a restart; `indexerstats` and `history` against the requests made, their dates, filters and pages; `indexer/testall` (200 and 400, the lifting of a hold, all indexers at once); every answer held to `fusenet-server/tests/shapes/prowlarr-v1.toml` with a check that every endpoint of the file was asked; and what Homepage, Homarr, Heimdall, Organizr and Notifiarr read, each from the client's source.
- `serve_indexer_feed.rs`, `serve_indexer_grab.rs`, `serve_indexer_limits.rs`, `serve_indexer_safety.rs` and `serve_indexer_secrets.rs` run the server with the fake Newznab indexer behind it (`tests/support/indexers.rs`): the caps an app reads, Sonarr's test sequence, the links in a feed and that no indexer key is in anything, the keys that open a feed, the download proxy and each status an app sees for what goes wrong, the upload that names its release, the limits an app sees as 429 and `Retry-After`, an item link to the LAN and a redirect to the metadata address, and the indexer's key searched for in every response, log and database page.
- `scale.rs` runs a large synthetic post and an NZB of 200,000 segments.

The `crash-points` feature builds the binary with the crash points of the engine and the server (`FUSENET_CRASH_AT=<point>`), a fake boot id (`FUSENET_BOOT_ID`) and the dispatcher's quick clocks (`FUSENET_TEST_TUNING=quick`), so that a test can stop `fusenet serve` and start it again as after a reboot. Run it with `cargo test -p fusenet-cli --features crash-points --test cli -- serve_holds:: serve_suspend:: serve_servers:: dod:: serve_ui_restore::a_crash_during_a_restore`.
- `soak.rs` runs ugly NZBs with seeded faults and checks that no run panics and every failure ends well. A subset runs by default. The full soak is `#[ignore]`d: `cargo test -p fusenet-cli --test cli -- --ignored --nocapture soak::soak_full`.
  To resume an interrupted soak, use the same revision, `FUSENET_SOAK_SEED` and
  `FUSENET_SOAK_ROUNDS` (default 3). Set `FUSENET_SOAK_CASES` to a case number
  from the log or an inclusive range such as `52-65`. Numbering starts at 1 and
  continues across rounds. Each case runs with both JSON and text output.
- `memory.rs` downloads gigabytes and is `#[ignore]`d.
- `src/messages.rs` renders every failure message and compares it with `tests/messages.txt`. Set `FUSENET_BLESS=1` to rewrite the file after a deliberate change.
- `serve_ui_prose.rs` reads every sentence the UI shows a reader (each hint, note, empty state, paragraph, placeholder and tooltip, on every page with nothing set up and with a server, an indexer, a category and jobs) and compares the list with `tests/ui_prose.txt`. Set `FUSENET_BLESS=1` to rewrite the file after a deliberate change, and review its diff: the UI has no usage text where the page already makes things obvious.

Run them with `cargo test -p fusenet-cli`. The [`verify`](../../.claude/skills/verify/SKILL.md) skill drives the same binary from the shell and keeps the evidence.

## Extended unpacking

On Linux, install 7-Zip at `/usr/bin/7z` and the util-linux `prlimit` at `/usr/bin/prlimit`. Use a build of 7-Zip with RAR support for encrypted RAR 4. The [container image](../../packaging/README.md#archive-tools) includes both tools for ZIP and 7z. Debian’s decoder omits the RAR codec, so encrypted RAR 4 and RAR archives nested inside other archives need a separate installation with that codec.

Enable **Unpack ZIP, 7z and nested archives with 7-Zip** in **Settings > Downloads**, set `unpack_archives = true` under `[downloads]`, or pass `--unpack-archives` to `fusenet download`. This setting only affects jobs that unpack. The native RAR reader still handles ordinary top-level RAR sets. Extra formats and nested archives must fit in one volume. Encrypted RAR 4 requires a password just as encrypted RAR 5 does.

7-Zip sends the listing and file contents to fusenet through pipes. It receives passwords on standard input. Fusenet checks relative paths, declared lengths, available CRCs and the decoder exit status before it publishes anything. It refuses links, split entries and ZIP entry comments. Nested files land beside their archive. The job counts extracted archives as well as their contents, and `--keep` keeps both.

One job can open up to 128 extra archives over four levels, with up to 16,384 files. The decoder has a 1 GiB address space and each listing must fit in 8 MiB. Expanded data across all extra layers must fit in 256 GiB and in 64 MiB plus 256 times the size of the archives passed to this stage. A failure leaves the original downloads in the work directory for a retry.
