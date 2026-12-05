# Verification of web server plan v2

Plan read: branch `web-plan-v2` at `1385322`, `docs/web-server/plan.md` (cited as `plan:<line>`), with `reviews/disposition.md` and the three v1 reviews. Engine claims checked against `b4dd295` with `git show`. reqwest checked in the local cargo registry (`reqwest-0.13.5`). Nothing was built or run.

**Verdict: ready after the listed fixes.** Every BLOCKER from v1 is fixed. 44 of the 47 BLOCKER and MAJOR rows are resolved as the reviews described them; 3 are partial (E-F7, E-F9, S-B8). v2 adds 8 MAJOR problems of its own, all plan-text fixes that need no new research: a first run that cannot start (V1), a setup token that the redaction layer hides (V2), a Host check that blocks legitimate clients (V3), a connection cap that its own test cannot pass (V4), two engine APIs used one milestone before they exist (V5), a disk hold that nothing releases in M3 (V6), proxied NZB files that are never deleted (V7), and the power-loss rule missing some work dirs (V8). Fix V1 to V8 before handover. The builder can take the MINOR items.

## 1. Disposition rows

R = resolved as the review asked. Alt = resolved differently, alternative judged. P = partial.

| Id | Verdict | Note |
| --- | --- | --- |
| C-B1 | R | HP10 step 1 (`plan:1156`) sends id-less requests to every indexer; Sonarr's test sequence is in M6 (`plan:1841`) and M7 (`plan:1851`) acceptance. |
| C-M1 | R | M3 has `[[category]]` `name` and `dir`, layout and history `name` (`plan:1799`); acceptance replays Sonarr's test with `tv`, and with Radarr's and Lidarr's categories. Real-user gap: no default categories, see V14. |
| C-M2 | R | Horizon rule (`plan:1159-1160`) walked against the review's A/B example: A's page 2 is fetched before anything below A's oldest date is served, so the example no longer repeats or skips. |
| C-M3 | R | Status table `plan:1048-1059`. |
| C-M4 | R | Field table `plan:175-186`; Readarr dropped from Connect. |
| C-M5 | R | Body rule `plan:633-650`; corpus `plan:1667-1680`; S3 uses it. |
| C-M6 | R | HP1 row `plan:854`. |
| E-F1 | R | HP20, in M3 with S7 in M0. |
| E-F2 | R | `output_dir` and `folder` stored at add, frozen at submit (`plan:982`, schema `plan:390-391`). |
| E-F3 | R | `folder_name`, `MAX_FOLDER_BYTES`, numbering inside the limit, `handle.name()` assert (`plan:983-985`, `plan:1444-1446`). |
| E-F4 | R | `JobControl`, guard dropped early, engine-owned invariant, `SubmitError` table (`plan:228`, `plan:859-866`, `plan:1487-1489`). |
| E-F5 | R | `NotSuspendable` outside the first pass (`plan:840`, `plan:849`). |
| E-F6 | R | `post_input` stored before renames; the finished record is kept until `acknowledge`. Checked in code: `WorkDir::finished` reads the record from the condemned dir and checks every file's size (`workdir.rs` at `b4dd295`, the `finished` and `clear_finished` functions), so `finished_earlier` after a crash is real. |
| E-F7 | Alt, P | Sound for active and held rows. Misses suspended `waiting` rows and retryable Failed rows that keep a journal. See V8. |
| E-F8 | R | Writer owns `nzb/`; sweep of `nzb/tmp/` only, before the bind (`plan:222`, `plan:505`). New leak in the proxy cache, see V7. |
| E-F9 | P | Per-job hold with `needed`, next job that fits (`plan:1339`). Nothing releases a disk hold until the M5 watchdog, and a mid-job `JobError::DiskFull` has no `needed`. See V6. |
| E-F10 | R | Retry copies the target (`plan:887`). |
| E-F11 | R | `flock`, bind before reconcile, `busy` hold (`plan:221-222`, `plan:862`). |
| E-F12 | R | `plan:984`, `plan:994`, e2e `plan:1002`. |
| E-F13 | R | `AUTOINCREMENT`, prune only unreferenced, copied name and title, `SET NULL` (`plan:376`, `plan:403-405`, `plan:515`). |
| E-F14 | R | Crash points and `strace` test. The stall-limit knob the hold test needs is unnamed, see V13. |
| E-F15 | R | `Yielded`, reservations, restart order, TLA+ entry (`plan:1589-1603`). |
| E-F16 | R | 8 MiB by bytes, in HP16. |
| S-B1 | R | Setup token plus Host check. The check now reaches further than the finding asked and blocks legitimate clients, see V3. |
| S-B2 | R | `plan:1116-1118`. |
| S-B3 | R | `no_proxy`, `referer(false)`, per-hop classification, resolver hook, `Policy::none` for apps. The header-drop rule cannot be built the way it is stated, see V12. |
| S-B4 | R | Full table and unwrapping (`plan:1203-1209`). |
| S-B5 | Alt | Sound. A per-indexer `allow_private` is explicit, covers tailnet names that resolve to `100.64/10`, and keeps a hostile public indexer off the LAN. M14's importer should set it for imported LAN indexers (one line). |
| S-B6 | R | Security model XSS row. |
| S-B7 | R | Body rule; Sonarr's key is in the query (compat "checked and sound"), so uploads are not refused. |
| S-B8 | Alt, P | Not raising `RLIMIT_NOFILE` is sound: the cap of 256 is far under any default limit. But the cap and the 1,000-idle-socket test contradict each other, see V4. |
| S-B9 | R | HP21. Its redaction set hides the setup token from the user, see V2. |
| S-B10 | R | Auth-modes table, sessions, setup token. |
| S-B11 | R | HP22. The first password has no fallback when `config.toml` cannot be written, see V20. |
| S-B12 | R | `["None"]` until M11, then the hardened contract; `set_config` allowlist `plan:1392`. |
| S-B13 | R | Feed key plus MAC over the indexer id, 24 h cache, `Content-Disposition` from the title. Key rotation turns pending links into indexer failures, see V11. |
| S-B14 | R | Secret-fields table and value-level test; `set_apikey` in M11. |
| S-A1 | R | Hard gate, complete list, avoided crates. One unlisted need, see V15. |
| S-A2 | R | CHECKs at `plan:433-438` evaluated by hand: a failed fetch (`finished`, `content` NULL, `storage` NULL) passes all six. |
| S-A3 | R | `outbound.rs` in M3. |
| S-A4 | R | Writer in M2. |
| S-A5 | R | `OutputExists` at a resubmit is Failed; the finished record exists (E-F6 row). |
| S-A6 | R | Same as E-F3. |
| S-A7 | Alt | Sound. M1's spikes S2 to S5 are small, S6 moved to M8, and a client written from Sonarr's source is the only gate the build machine can run. |
| S-A8 | R | Permissions and the watched folder in M5; schedules and notifications in Non-goals. |
| S-A9 | Alt | Sound. G4 now promises SABnzbd's full surface with dates, and Prowlarr Tier 3 is Q1 with its cost and users. |
| S-A10 | R | All four spike criteria fixed. |

Disposition counts check: 7 C, 16 E, 24 S rows = 47; 5 BLOCKERs (C-B1, E-F1, S-B1, S-B2, S-B3). MINOR rows C-m1 to m16, E-F17 to F30, S-B15 to B17 and S-A11 to A15 were each found in the plan.

## 2. Findings

### V1. MAJOR: `fusenet serve` cannot start on a first run, because the engine refuses an empty server list

- **Sections.** Product step 1 (`plan:100`), Process model (`plan:223`), restart sequence (`plan:781`), Phase 1 `set_servers` (`plan:1529`).
- **Evidence.** `Engine::new` calls `config.validate()` first (`crates/fusenet/src/engine.rs:97-98`), and `validate` returns `ConfigError::NoServers` for an empty list (`crates/fusenet/src/config.rs:170`, test at line 228). The plan builds one `Engine` before serving and keeps it for the process life. But step 1 has the user add the first news server on the setup page, after start. `set_servers` arrives only in M4, and it also returns `ConfigError`. The plan also never says where `fusenet serve` finds `config.toml`. The CLI looks in `$XDG_CONFIG_HOME/fusenet/config.toml` or `~/.config/fusenet/config.toml` (`crates/fusenet-cli/src/config.rs:1, 91-93`), and `data_dir` itself is read from that file. A Docker first run with an empty `/config` therefore has no file to read and could not build an engine anyway.
- **Change.** In Process model, hold the engine in a slot that is empty until at least one enabled `[[server]]` exists. With no engine, adds still queue, and the dispatcher shows each job as held `servers` with the label `HELD: no news server configured`. The setup page writes `[[server]]` through the config writer, and the reload builds the engine (this is allowed before M4, because no engine exists yet). State the config path: `--config`, then `FUSENET_CONFIG`, then the XDG default. The Docker image sets `FUSENET_CONFIG=/config/config.toml`. The writer creates a missing file at first run. Add an M2 acceptance item: start with no config file and no server, finish setup, and add a server without a restart.

### V2. MAJOR: the setup token is printed to the log and also redacted from every log line

- **Sections.** HP8 first run step 1 (`plan:1095`), HP21 redaction and proof (`plan:1357`, `plan:1361`).
- **Evidence.** HP8 prints the token to stdout and the log so that `docker logs` shows it. HP21 puts "the setup token" in `redact.rs`'s value set, whose tracing layer "replaces each with `***` in every log line". HP21's proof greps every log file for every secret value. A builder who follows both shows `***` in `docker logs` and fails the grep test. The UI first run then works only through `docker exec ... fusenet auth set-password`.
- **Change.** In HP21, take the setup token out of the value set. Write the token line straight to stdout and the log file, outside the tracing layer. Redact the token by name in inbound logs (the `/setup` form field). Exclude the token from the value-level grep, and add an e2e test that reads the token from the server's stdout and completes `/setup` with it.

### V3. MAJOR: the Host allow-list blocks legitimate clients that SABnzbd's own check lets through

- **Sections.** HP8 Host allow-list (`plan:1102-1112`), hard requirements (`plan:1406`), Q6.
- **Evidence.**
  - The check applies to "every request that no key or token authenticates". That includes `mode=version`, `mode=auth` and `/ping`, which need no key (`plan:1078`). The plan's own hard-requirement row says Mylar3 calls `version` without a key. A Mylar container that reaches `http://fusenet:7272` sends `Host: fusenet`, gets 403, and fails its version gate. Uptime monitors that call `/ping` by a container or DNS name fail the same way.
  - The check also applies to the UI after a password is set. SABnzbd checks the Host only while no login is set (S-B1 evidence, `interface.py:227-262`). Inside a container, `gethostname()` returns the container's name, not the host's, so a user who browses `http://tower:7272` (Unraid's default server name) or `http://nas:7272` gets 403 for good. The plan's claim that "ours is not" a Docker support issue holds for the APIs only.
  - After a password is set, the check adds little. A rebinding page has no session cookie (`SameSite=Strict` binds it to the real host) and cannot pass the login.
- **Change.** Exempt `mode=version`, `mode=auth`, `/ping` and `/static/*`: they reveal nothing secret and change nothing. Apply the check to every UI route and `/setup` while no password is set, and to every request authorized by address (`local_bypass`). With a password set, apply it to `/login` and `/setup` only. Update Q6's default, and add a test for each: an unauthenticated `mode=version` with `Host: fusenet` answers. With a password set, `GET /` with `Host: tower` redirects to `/login`.

### V4. MAJOR: the connection cap makes the idle-socket test fail

- **Sections.** HP8 connection limits and proof (`plan:1132`, `plan:1140`), M2 acceptance (`plan:1787`), budgets (`plan:1934`).
- **Evidence.** At most 256 connections are open, "a 257th waits in the kernel backlog", and the header timeout is 10 s. The proof requires that 1,000 idle sockets do not stop a Sonarr-shaped poll from answering inside its p99 budget, which is 25 ms. With 256 idle sockets holding every slot, a new poll connection waits in the backlog until a header timeout frees a slot, up to 10 s. An attacker who reconnects at once keeps the slots full. Sonarr's poll reuses its connection only within the 60 s idle timeout, and its cadence is about 1 minute, so it often needs a new connection.
- **Change.** Add a per-source-address cap (for example 32), so one LAN host cannot take every slot. At the total cap, close the connection that has waited longest without sending a complete request header, instead of leaving the new one in the backlog. Restate the test: 1,000 idle sockets from one address, plus a poll from another address on a fresh connection, inside 25 ms.

### V5. MAJOR: M3 uses `Engine::discard` and `Engine::leftovers`, which arrive in M4

- **Sections.** HP4 `del_files` (`plan:994`), restart sequence (`plan:807`), M3 deliverables (`plan:1802-1803`), Phase 1 (`plan:1532-1535`).
- **Evidence.** Tier 1 at M3 includes history `delete` with `del_files`. For a Failed row, HP4 calls `Engine::discard(content)`. Sonarr calls this for every failed download when `removeFailedDownloads` is on, its default (compat M6, `Sabnzbd.RemoveItem`). The M3 restart reconciliation calls `leftovers()`. Both functions are Phase 1, delivered in M4. At M3, every failed job's partial download (often several GB) stays in `work_dir`, and the restart step has nothing to call.
- **Change.** Move `leftovers` and `discard` (with `DiscardError`) into the plan's "Groundwork before the slice" (M0). They use the existing `*.removing` protocol (`workdir.rs:191-221`) and need no other Phase 1 change. Add "delete a Failed row with `del_files=1`, assert the work dir is gone" to M3 acceptance.

### V6. MAJOR: in M3, nothing releases a disk hold

- **Sections.** HP17 (`plan:1312-1316`), HP20 disk row (`plan:1339`), M3 acceptance (`plan:1809`), journey `serve-hold` (`plan:1712`).
- **Evidence.** M3 holds disk jobs. Only the M5 watchdog releases a hold, "when free space exceeds `needed + download_free`". But M3's acceptance includes the disk-hold test, which asserts the job is not resubmitted "until space returns", and so needs a release. Under M3 as written, a mid-job disk-full holds the job for good, and Sonarr shows it `Queued` forever. A mid-job `JobError::DiskFull` carries only `path` (`crates/fusenet/src/error.rs:114-117`), so `needed` is undefined for that hold.
- **Change.** In M3, the dispatcher re-checks free space for disk-held jobs every 60 s and before each dispatch (statvfs on `spawn_blocking`). M5's watchdog then replaces this check. For a mid-job hold, set `needed` to `bytes_total - bytes_done` plus the unpack estimate the engine uses for `SubmitError::DiskFull` (`engine.rs:227-241`), or release when free space rises above `download_free` and let a resubmit's `ensure_room` decide.

### V7. MAJOR: NZB files that the download proxy caches are never deleted

- **Sections.** Data model retention (`plan:511-516`), HP7 cache (`plan:1041-1042`).
- **Evidence.** The writer deletes an NZB "in the same step that removes or finishes the last row that needs it", and a grab keeps it for 24 h. A proxied NZB that no job uses, or whose job finished inside those 24 h, never gets a later step that deletes it. The hourly prunes cover `release`, `indexer_event` and `warning` only. Sonarr downloads every grabbed NZB through the proxy. Each one Sonarr rejects, or sends to another client, or that finishes the same day, stays in `nzb/` forever. Unbounded growth of `nzb/` is the problem C-m8 was raised to fix.
- **Change.** Add to retention: the hourly prune deletes `nzb/<content>.nzb` when its newest `grab.at` is over 24 h old and no row in `grabbing`, `waiting`, `held`, `active` or retryable Failed has that content. The writer runs the prune. Add a test: grab through the link, never add, advance the clock, and check the file is gone.

### V8. MAJOR: after a power loss, suspended and failed jobs still resume from an untrusted journal

- **Sections.** HP2 power loss (`plan:913`), restart sequence (`plan:791-793`), M4 (`plan:1819`).
- **Evidence.** The discard covers "every active and held job's work dir". From M4, a user-paused first-pass job goes to `waiting` with its journal kept (HP1 M4 column `plan:849`; crash row `after_suspend_commit`, `plan:904`). A Failed job keeps its work dir for retry (engine-state "checked and sound", `scheduler/ending.rs:172-176`). After a reboot, both resubmit later and trust `Done` records whose pages may be zeros, which is the case E-F7 described. The alternative is sound only for the rows it lists.
- **Change.** When `boot_id` differs and `clean_exit` is 0, discard the work dir of every unfinished row with `first_submit` set, whatever its phase. Mark retryable Failed rows `journal_untrusted`, and discard at their retry, so the failed files stay inspectable until then. Add both cases to M4's power-loss test.

### Minor

| # | Section | Evidence | Change |
| --- | --- | --- | --- |
| V9 | HP1 `plan:855`, HP20 `plan:1342`, graceful stop `plan:230` | `Interrupted` is in `is_transient`, and "`wait()` ends with a transient error: hold the job". A SIGTERM ends the active job `Interrupted`, so a follower that obeys holds it, though the stop rule says the row stays `active`. A suspend in M4 should go to `waiting`. | `Interrupted` never holds: on shutdown, leave the row active; after `Stopping`, commit `waiting`. |
| V10 | HP20 `plan:1338`, HP3 `plan:948` | A `servers` hold adds pause reason `servers`. HP3 says the header `status` is `Paused`, but not what `queue.paused` says. If it is `true`, Sonarr marks every item Paused (`Sabnzbd.cs` queue mapping: `sabQueue.Paused && priority != Force`), which undoes Q12's `Queued`. | State that `queue.paused` reflects only the `user` reason and `pause_int`. |
| V11 | HP7 status table | After **Rotate feed key**, links held in Sonarr's pending releases answer 401. Sonarr treats any status other than 404 and 410 as `ReleaseDownloadException` and backs off the whole indexer (C-M3 evidence). | When the MAC verifies but the key is wrong, answer 410: the link provably was ours and is revoked. |
| V12 | HP12 `plan:1198` | reqwest 0.13.5 `redirect::Attempt` exposes only `status`, `url` and `previous` (`redirect.rs:169-201`). Headers are stripped only by the fixed list in `remove_sensitive_headers` (`redirect.rs:239`), so a custom policy cannot drop `X-Api-Key`. | State that indexer and `addurl` calls carry keys only in the query, which a redirect's `Location` replaces, and never in a header. Otherwise follow redirects by hand with `Policy::none()`. |
| V13 | HP20 proof `plan:1349` | "The stall limit shortened" in an M3 e2e of the real binary. `stall_limit` is a `Tuning` default (`tuning.rs:75`) with no config key (`crates/fusenet-cli/src/config.rs` has none). | Name the knob: an environment override compiled only with `crash-points`. |
| V14 | M3 `plan:1795-1803` | A builder must guess: the job name for `addfile` (Sonarr sends no `nzbname`, only the file name `<title>.nzb`); what `priority=-100` and `pp` resolve to before M5's category settings; that no category but `*` exists, so a real Sonarr's Test fails "category does not exist" until the user edits TOML; and that a `[[server]]` edit needs a restart before M4. | State: name = `nzbname`, else the file name without `.nzb` or `.nzb.gz`, else the NZB title. In M3, `-100` means Normal and `pp` is `default_pp`. First run writes `tv`, `movies` and `music` with their Newznab lists. Before M4, a server edit needs a restart. |
| V15 | Dependency sign-off | axum's `Sse` takes a `Stream`. The workspace has no `futures-util` or `tokio-stream` (root `Cargo.toml` `[workspace.dependencies]`), and neither is in the sign-off table. | Add `futures-util` (already in axum's tree, "check at sign-off") from M1 (S5's SSE client). |
| V16 | Domain types `plan:297-343` | `content: Option<JobId>` and `target: Option<Target>` sit beside `phase`, so the Rust type does not rule out "a grabbing job with a content hash, a waiting job without one". Only the SQL CHECK rules them out. The `target` comment also forgets failed fetches. | Move `content` and `target` into the `Phase` variants that have them, or restate the claim for the schema. |
| V17 | Text | "Tier 2 shapes:" appears twice (`plan:1419`, `plan:1421`). `serve-queue-control` puts `pause_int` in M3 or M4 (`plan:1714`), but `pause_int` is an M5 deliverable (`plan:1829`). | Delete one heading; move `pause_int` to the journey's M5 part. |
| V18 | HP20 busy row | A `busy` hold for `JobError::Io` with `EIO` retries every 30 s with no cap. A failing disk loops forever. | Cap it like `servers`: three holds with no new bytes write Failed. |
| V19 | HP2 "Engine finishes", HP4 | "fsync every file and the folder" makes the folder's contents durable, not the folder's own entry in `<complete_dir>/<category dir>`. After a power loss, history can say `Completed` for a folder that is not there. | Also fsync `output_dir` before the `Completed` commit, and add it to the `strace` order test. |
| V20 | HP22 `plan:1374-1375` | When `config.toml` cannot be replaced atomically (single-file bind mount, read-only dir, a NixOS store symlink), the writer refuses. Keys fall back to `secrets.toml`, but `password_hash` has no fallback, so `/setup` fails. | Write `password_hash` (and session-affecting secrets) to `secrets.toml` under the same rule as generated keys. |
| V21 | HP1 `OutputExists` row, HP2 first submit | `first_submit` is committed before `submit`. On `OutputExists` at first submit, the plan re-picks the folder, changing a target it calls frozen. After a crash at `after_first_submit_commit`, restart sees `first_submit` set, treats the call as a resubmit, and writes Failed. | Define first submit as "the engine has no work dir for this content". Re-pick and commit the new folder in one writer step before submitting again. |

## 3. The first usable slice (M3)

From the plan alone, a builder can deliver M3 once V1, V5, V6 and V14 are fixed: everything else M3 needs (writer, `nzb/`, outbound client, folder rule, serial dispatcher, holds, follower, `Moving`, Tier 1 shapes, restart and crash points) is specified with its tests.

Walked against compat's source reading of Sonarr:

| Step | Result at M3 |
| --- | --- |
| Test: `version` | `"4.5.0"` passes the version regex. |
| Test: `get_config` | Pinned `misc` with absolute `complete_dir`, no `*_categories`, `history_retention_option`. Passes once `tv` exists. With only `*` (no default categories, V14) it fails "category does not exist". |
| Test: sorter, `dir` not ending in `*` | Passes (`Sorters` absent is empty; `dir` rule `plan:990`). |
| `addfile` | Key in the query, so the file part is accepted after the key check. `{"status":true,"nzo_ids":[...]}`. |
| Queue polling | Status in the 16 names, `timeleft` format, `cat` = `tv`, quoted numbers. Held jobs show `Queued` unless `queue.paused` is true (V10). |
| History and `storage` | Folder = history `name`, so Sonarr's topmost-ancestor rule picks the job folder. `Completed` only after sync. |
| Import | Works when Sonarr can read the path. Permissions come in M5. Typical Docker setups share PUID and PGID, so this is a known gap, not a blocker. |
| Remove | Completed: folder already gone is success. Failed: needs `discard` (V5). |
| Outage | Jobs held under the same `nzo_id`; no Failed rows, so no blocklisting. |

Verdict: once V1, V5 and V14 are fixed, a real Sonarr can save fusenet as its client, download, import and clean up at M3.

## 4. Checked and found sound

- Every disposition link target exists in v2. Q numbers cited in the body match the questions (Q1, Q4, Q6, Q8, Q9, Q10, Q12, Q13, Q15, Q17, Q19, Q26, Q27, Q33, Q34, Q41). The dispatch table has the 15 rows S3 names.
- Milestone graph: no milestone uses work from a later one, except V5 and V6 and the `pause_int` slip (V17). M6 needs only M3 (outbound client, store). M10's entry is M8 (the Apps page). M12's bench uses `addlocalfile`, which M9 delivers. M13's TLA+ entry matches E-F15.
- Engine facts used by v2: `check_servers` exists (`engine.rs:346`), so M3's server probe needs no Phase 1 work. `JobEvent::ServerUnavailable` (`events.rs:66`), `JobError::{AllServersFailed, DiskFull, Interrupted}` and `SubmitError::DiskFull` exist. The finished-record mechanism behind `acknowledge` is in `workdir.rs`, and `mark_published` only warns on failure, which leaves the `OutputExists` path as the plan describes. `messages.txt` and the verify skill's `features/README.md` exist.
- Token: 8 + 4 + 16 bytes is 38 base64url characters. The indexer id fits `u16` for ids 1 to 999.
- Schema CHECKs, evaluated for grabbing, waiting, held, active with `post_step`, completed, and failed fetch: each legal row passes, and each illegal row named in S-A2 and A13 fails.
- Feed key in links: Connect already stores the feed key in each synced indexer and the full key in the download client. Sonarr fetches the link exactly as written, and its cleanser hides `apikey`. Nothing an app stores gains a new secret.
- Held state against the apps: Sonarr has no queue timeout for SABnzbd items, so a `Queued` held job waits without being failed or blocklisted. The three-hold cap and **Fail now** bound it.
- Setup token in Docker and Unraid: the token is in `docker logs` and Unraid's log view (once V2 is fixed), and `fusenet auth set-password` works through `docker exec` on a distroless image.
- SSRF table, embedded-IPv4 unwrapping and opt-ins. Hostile-string XSS test. `local_roots` descriptor check. `set_config` allowlist.
- The disk-full fail text matches Sonarr's Warning mapping.
