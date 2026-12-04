# Review: client compatibility (the clients' lens)

Reviewer lens: play Sonarr, Radarr, Lidarr, Readarr, Prowlarr-as-a-client, NZBHydra2, Home Assistant, Homepage, Homarr, LunaSea and the other named clients against the contracts in `web-plan:docs/web-server/plan.md`, walking each client's real requests through the plan.

Upstream source read for this review (behaviour only, nothing copied), fetched 2026-12-04 from the `develop` branches on raw.githubusercontent.com:

- Sonarr `src/NzbDrone.Core/`: `Download/Clients/Sabnzbd/{Sabnzbd.cs, SabnzbdProxy.cs, SabnzbdSettings.cs, SabnzbdCategory.cs, SabnzbdQueueItem.cs, SabnzbdHistoryItem.cs, SabnzbdDownloadStatus.cs, JsonConverters/*}`, `Download/{UsenetClientBase.cs, DownloadService.cs, ProcessDownloadDecisions.cs, NzbValidationService.cs}`, `Indexers/{HttpIndexerBase.cs, Newznab/Newznab.cs, Newznab/NewznabRequestGenerator.cs, Newznab/NewznabRssParser.cs, Newznab/NewznabCapabilitiesProvider.cs}`, `Sonarr.Api.V3/{DownloadClient/DownloadClientResource.cs, Indexers/IndexerResource.cs}`, `Sonarr.Http/ClientSchema/SchemaBuilder.cs`, `NzbDrone.Common/Http/Dispatchers/ManagedHttpDispatcher.cs`.
- Radarr, Lidarr, Readarr, Whisparr: `Download/Clients/Sabnzbd/SabnzbdSettings.cs`, `Download/UsenetClientBase.cs`, `*.Api.V*/Indexers/IndexerResource.cs`.
- Prowlarr: `Download/Clients/Sabnzbd/SabnzbdProxy.cs`, `Prowlarr.Api.V1/Indexers/NewznabController.cs`, `Prowlarr.Http/Extensions/RequestExtensions.cs`.
- Homarr `packages/integrations/src/prowlarr/prowlarr-integration.ts`, `base/servarr-service-version.ts`; Home Assistant `homeassistant/components/sabnzbd/{manifest.json, coordinator.py}`.
- GitHub repo metadata (`api.github.com/repos/...`) for archive status.
- Fixtures on `web-plan`: `err_no_mode`, `addurl_query_emptybody`, `queue_with_jobs`, `get_config`, `version_trailing_slash`; `crates/fusenet/src/ids.rs` for `JobId`.

Line numbers below are from those fetched files.

## Findings

### B1. BLOCKER: the aggregate feed returns nothing to an RSS sync or an indexer test

**Plan section.** HP10 step 1 ("With no `q` and no supported id, skip that indexer"), HP9 Proof, M6.

**Evidence.**
- Sonarr's RSS request is `t=tvsearch&cat=<cats+anime>` with no `q` and no id. `NewznabRequestGenerator.GetRecentRequests` (lines 196-212) calls `GetPagedRequests(MaxPages, categories, "tvsearch", "")`. Radarr's RSS request is `t=movie` the same way.
- Walk it through HP10. The request has no `q` and no id, so the request has "no supported id" for every indexer. Every indexer is skipped, the merged list is empty, and the feed returns an empty channel.
- Sonarr's **Test** fetches that first RSS request and fails on an empty result: `HttpIndexerBase.TestConnection` (around line 385) returns `IndexerValidationNoResultsInConfiguredCategories`. RSS sync also gets nothing.
- The same rule breaks Prowlarr and NZBHydra2 when a user adds fusenet's aggregate as a generic Newznab indexer. Both test with an id-less query.
- HP9's own proof says "an id-less RSS query returns at least one item". As written, HP10 contradicts that proof. M6 has no acceptance test that would catch it, because the M6 paging test sends queries.

**Change.**
- Restate step 1: "If the request carries one or more ids and no `q`, skip an indexer whose caps support none of those ids. A request with neither `q` nor ids is an RSS request: send it to every enabled indexer that supports the function, or `search` as Sonarr does."
- Add to M6 acceptance: Sonarr's test sequence against `/newznab/api` and against `/api?t=`. That sequence is `t=caps`, then the id-less `tvsearch` with `cat`, which must return at least one item. Add an id-only `tvsearch` with a mix of id-capable and title-only fake indexers.

### M1. MAJOR: M3 claims SABnzbd Tier 1 for Sonarr, but defers what Sonarr's test needs

**Plan section.** Milestones M3 and M4, the SABnzbd Tier 1 row, and the hard-requirements table.

**Evidence.**
- Sonarr's default category is `tv`: `SabnzbdSettings` constructor, `TvCategory = "tv"` (line 42). Radarr defaults to `movies` and Lidarr to `music`.
- `Sabnzbd.TestCategory` (lines 457-480) fails with `DownloadClientValidationCategoryMissing` when that category is not in `get_config` `categories`. It also fails when `dir` ends in `*`.
- M3 defers "categories beyond `*`" to M4. So at M3 an unchanged Sonarr cannot save fusenet as a download client.
- The Tier 1 hard requirement "history `storage` folder named like the slot `name`" also lands only in M4 (folder layout, `serve-history-handoff`). Yet M3 says Tier 1 "Blocks M3".

**Change.**
- Move `[[category]]` with `name` and `dir`, the folder layout and the history-`name` rule into M3. Keep `pp`, `priority`, `script` and `newznab` in M4.
- Alternatively, rename M3 to "queue engine" and move the Tier 1 claim and the arr contract tests to M4.
- Add an M3 (or M4) acceptance item that replays Sonarr's exact test sequence with `cat=tv`: `version`, then `get_config`, then the category check, then the sorter check.

### M2. MAJOR: lazy deeper paging in the aggregate makes repeats and gaps

**Plan section.** HP10 steps 3 to 5 and its Proof.

**Evidence.** A concrete walk:

1. Indexer A returns a full page of 100 items spanning now to -1 h.
2. Indexer B returns a full page of 100 items spanning now to -10 h.
3. The merged, date-sorted list has 200 items. `offset=0` and `offset=100` serve all of them, including B's items from -2 h to -10 h.
4. `offset=200` runs past the fetched list, so step 5 fetches A's page 2 (items from -1 h to -2 h).
5. Those items sort into positions that were already served. The slice at 200 then repeats B items, and A's page 2 is never served.

Sonarr reads a page with items older than its last-seen date as "fully updated" (`HttpIndexerBase` lines 172-177). So the missed items are lost for that sync, with no gap warning. The proof as written ("no repeats and no gaps") cannot pass unless the fake indexers' date ranges happen not to interleave.

**Change.**
- Serve only down to a horizon. The horizon is the latest of the oldest dates fetched from the indexers whose last page was full. Before serving a slice below the horizon, fetch the next page from those indexers and re-merge.
- State this rule in HP10.
- Make the paging test use interleaved date ranges, and use one indexer whose dates are much denser than the others'.

### M3. MAJOR: the download proxy's error codes punish Sonarr's whole indexer for one bad release

**Plan section.** HP7 status table.

**Evidence.**
- `UsenetClientBase.Download` (lines 61-78) maps HTTP 404 and 410 to `ReleaseUnavailableException` and every other HTTP error to `ReleaseDownloadException`.
- `DownloadService` (lines 172-181) answers `ReleaseDownloadException` with `_indexerStatusService.RecordFailure(indexerId)`. That is Sonarr's escalating backoff on the whole indexer entry, for both RSS and search.
- Under Prowlarr's 301, Sonarr fetches upstream itself. An upstream 404 or 410 becomes "release unavailable", and a non-NZB body fails `NzbValidationService` with `InvalidNzbException`. `ProcessDownloadDecisions` (lines 207-223) treats both as Rejected or Skipped, with no indexer penalty.
- Under the plan, "Upstream not an NZB → 422" and "Other upstream failure → 502" both become indexer failures in Sonarr. The table also has no row for an upstream 404, 410 or `<error code="300">`, which is the usual answer for a DMCA-removed release, so those fall to 502.
- The result: every takedown backs off fusenet's indexer in Sonarr, where Prowlarr's would not.

**Change.** Add rows and change two:

| Condition | Change |
| --- | --- |
| Upstream 404, 410, or error code 300 | Add a row: 404 with a Newznab `300` error |
| Upstream 200 with a body that is not an NZB | Change from 422 to 404 (or pass the body through unchanged) |
| 502 | Keep only for transport errors and upstream 5xx |
| 403 (auth) and 429 + `Retry-After` | Keep |

Add a contract test that asserts the HTTP status the arrs see for each upstream failure class against the fake indexer.

### M4. MAJOR: the inferred download-client field names are wrong for Readarr, and Readarr is archived

**Plan section.** "Connect Sonarr or Radarr in one step", M9 entry criteria, Risks ("Readarr is retired upstream (guess)"), HP13 Connect row.

The plan asks to confirm these names before M9. They can be confirmed now, and were.

**Field names, from each app's `SabnzbdSettings.cs`.** `SchemaBuilder` camel-cases the property name, and no `FieldDefinition` sets a `Name`.

| App | Category field | Priority fields | Default category |
| --- | --- | --- | --- |
| Sonarr | `tvCategory` | `recentTvPriority`, `olderTvPriority` | `tv` |
| Radarr | `movieCategory` | `recentMoviePriority`, `olderMoviePriority` | `movies` |
| Lidarr | `musicCategory` | `recentMusicPriority`, `olderMusicPriority` | `music` |
| Readarr | **`musicCategory`** (not `bookCategory`) | **`recentTvPriority`, `olderTvPriority`** | `Readarr` |
| Whisparr | `tvCategory` | `recentTvPriority`, `olderTvPriority` | `tv` |

The common fields are `host`, `port`, `useSsl`, `urlBase`, `apiKey`, `username` and `password`. The resource level carries `enable`, `protocol`, `priority`, `removeCompletedDownloads` and `removeFailedDownloads` (`DownloadClientResource.cs` lines 8-12).

**Readarr.** `Readarr/Readarr` is `archived: true`, with its last push on 2025-06-27 (GitHub API).

**Change.**
- Replace "inferred" with the table above and drop the M9 entry criterion.
- Drop Readarr from the Tier 1 client lists and from M9, or mark it "legacy, unmaintained". Remove its risk row.
- Derive `useSsl` from the scheme of `fusenet_url`. The plan's sequence lists only host, port, urlBase and apiKey.

### M5. MAJOR: the `/api` route tests use curl's request shapes, not the clients'

**Plan section.** URL dispatch (parameter merge), HP6 Proof, S3 spike, SABnzbd fixture replay.

**Evidence.**
- Prowlarr's `addurl` is `BuildRequest("addurl").Post()` with every parameter in the query (Prowlarr `SabnzbdProxy.cs` lines 66-70) and no body.
- The .NET dispatcher sets `requestMessage.Content` only when `ContentData != null` (`ManagedHttpDispatcher.cs` line 93). So the request carries no `Content-Type`.
- The fixture `addurl_query_emptybody` was captured with `curl --data`, which adds `Content-Type: application/x-www-form-urlencoded`.
- An axum `Form` extractor, or any content-type-gated body parser, answers 415 for Prowlarr's request yet passes the fixture replay. HP6's proof ("replays every fixture's request path") inherits the gap.
- The merge rule says routing reads multipart fields too. That requires buffering the body before routing, and the plan does not say so.

**Change.**
- The `/api` handler reads the body once, capped at 100 MiB, whatever the `Content-Type`. It treats a missing or unknown type as no body, then routes and extracts from that buffer.
- Add `tests/client-requests/`, a corpus of request shapes written from client source with a citation per entry, and route every entry in `routes.rs`:
  - Sonarr `addfile`: multipart part `name`, `application/x-nzb`, `mode`, `cat`, `priority`, `apikey` and `output` in the query.
  - Prowlarr `addurl`: a POST with no `Content-Type` and `Content-Length: 0`.
  - Mylar `addurl` with everything in the form body.
  - Homarr `GET /api` with `X-Api-Key` and no query.
  - Homepage `GET /api/?apikey=&output=json&mode=queue`.
  - Sonarr Newznab `GET {base}{apiPath}?t=caps&apikey=` against `/3/api`, `/newznab/api` and `/api`.
  - The Sonarr download link with no key.

### M6. MAJOR: deleting a job that is still post-processing has no defined behaviour

**Plan section.** HP4 (`del_files=1` on a history row), HP1 table ("User deletes the active job").

**Evidence.**
- `Sabnzbd.RemoveItem` (lines 197-214) looks the id up in the queue. For anything not in the queue it calls `history&name=delete&del_files=1&archive=1` (or `archive=0` only when Failed).
- Under the plan's HP3, a job in `Verifying`, `Repairing`, `Extracting`, `Moving` or `Running` is listed in history while the engine (or a server step) is still running. A user who removes it from Sonarr's queue, or Sonarr's own cleanup, therefore sends a history delete for a live job.
- HP4 defines `del_files` only for Completed and Failed. HP1's `cancel()` is reached only from the queue path.
- The follower later writes an outcome into an archived or deleted row, and the folder that `del_files` asked to remove is published anyway.

**Change.** Add a row to HP1's table: "History delete of a row whose phase is `active`, or whose `post_step` is set: `cancel()` the engine job, or let the server step finish. Then apply `del_files` and `archive` as for Failed." Add it to the `serve-queue-control` journey.

### Minor

| # | Plan section | Evidence | Change |
| --- | --- | --- | --- |
| m1 | HP13, HP3, fixture comparison | Sonarr's `SabnzbdConfigMisc` declares `tv_categories` and `movie_categories` as `string[]` with no converter (`SabnzbdCategory.cs`); only `date_categories` has `SabnzbdStringArrayConverter`. A string value there fails the whole `get_config` deserialization, and with it the Test and every `GetStatus`. Real 4.5.4 omits these keys (`get_config.body`). The plan never pins the `misc` key set. Also, the comparator ("every key present on both sides") applied to `get_config` would demand all 158 `misc` keys plus the notification sections. | Pin `misc` to the keys clients read, with their types: `complete_dir`, `download_dir`, `history_retention`, `history_retention_option`, `history_retention_number` (int), `pre_check` (int 0), `api_key`, `nzb_key`, `url_base`, `no_dupes`, `replace_spaces`, `replace_dots`. Never emit `*_categories`. Compare `get_config` as a subset in the deviations file. Add a Sonarr-model deserialization contract test. |
| m2 | Sequence "Sonarr RSS sync" | The diagram checks "query limit left" before the cache lookup. A cache hit that costs the indexer nothing is refused with 429, and Sonarr then backs off the indexer (`HttpIndexerBase` lines 245-248). | Check the query limit only on a cache miss. |
| m3 | HP12, HP7 | nZEDb and NNTmux download links carry the key as `r=` (with `i=` the user id), not `apikey=`. Redacting by parameter name misses it in logs and in `release.upstream_url` errors. `guid`, `comments` and `coverurl` are passed through to clients unchanged. | Redact by the key's value, not the parameter name. Drop or rewrite any feed attribute that contains an indexer key. Add a fake-indexer mode that uses `r=`. |
| m4 | HP7, `[[indexer]] id` | The token names a `release_id`, and nothing ties it to the `{id}` in the path. Indexer ids are user-chosen, so they can be reused, and Sonarr caches caps for 7 days per URL (`NewznabCapabilitiesProvider` line 35). | Verify that the path `id` equals `release.indexer_id`. Never reuse a deleted indexer's id. |
| m5 | HP12, job lifecycle | An `addurl` refused by the SSRF policy (for example a LAN NZBHydra2 reached with the NZB key) would sit in `Grabbing` and retry. | Fail at once with a message that names `addurl_allowed_hosts`. |
| m6 | HP1 suspend, HP3 | A suspended or preempted job returns to `Waiting`, and `mbleft` (computed from rows) reverts to `mb`. Sonarr's progress jumps back to 0 %. | Persist `bytes_done` at suspend and use it in `mbleft` and `percentage`. |
| m7 | HP3 | Research §1.4: the queue header `mb` and `mbleft` count only jobs that are not paused. The plan does not carry this rule over. | State it beside the `noofslots` rule. |
| m8 | Data model, retention | Sonarr's default cleanup sends `archive=1` for every imported job (`SabnzbdProxy.RemoveFromHistory`). Archived rows "reference" their NZB, so `nzb/` grows without bound. SABnzbd keeps no NZB for completed jobs by default. | Delete the NZB file once a row is Completed (archived or not). Keep it only for retryable Failed rows. |
| m9 | Lifecycle "retry" | Retry is defined as "same NZB, same work dir". A Failed `addurl` (content NULL) has neither. | Retrying a failed fetch re-enters `Grabbing` with the stored URL. |
| m10 | Tier tables, Q37 | `JagandeepBrar/LunaSea` is archived (last push 2025-04-03). | Mark LunaSea "unmaintained; best effort". Keep it only because of its strict casts. |
| m11 | Base URL and reverse proxies | Prowlarr trusts `X-Forwarded-Proto` from anyone (`RequestExtensions.GetServerUrl`, lines 93-105). fusenet trusts it only from `trusted_proxies`, which defaults to empty. Behind a TLS proxy with that left unset, feed links come out `http://`. | Show a health warning when requests arrive with `X-Forwarded-*` from an untrusted peer. Document `public_url`. |
| m12 | URL dispatch rows 7 and 8 | `/api/v1/indexer/{id}/download` matches both row 7 (token) and row 8 (`/api/v1/*`, full key). | Say that row 7 wins. Pin it in `routes.rs`. |
| m13 | Risks, row 2 | "Sonarr re-serializes the NZB" is now **read, not inferred**. Sonarr, Radarr and Lidarr pass `response.ResponseData` unchanged to `AddFromNzbFile`, then to `AddFormUpload("name", …)` (`UsenetClientBase.cs` lines 57-90; `SabnzbdProxy.DownloadNzb`). The .NET client's automatic decompression means `Content-Encoding: gzip` does not change the bytes. One caveat: when the first download client fails, Sonarr downloads again for the next (`DownloadService` loop), so one grab can make several `grab` rows. | Downgrade the risk, cite the source, and match on the newest `grab` row by content. |
| m14 | `app_remote` | The primary key is `(app, kind, local_id)`. For the download client, `local_id` is NULL, and SQLite allows duplicate NULLs in a non-rowid-alias primary key, so the "converges" claim can create duplicate client rows. | Use `local_id INTEGER NOT NULL`, with 0 for the download client. |
| m15 | Connect flow | Sonarr, Radarr and Lidarr indexers carry `downloadClientId` (`IndexerResource.cs` line 15). With 0, a user who also has a real SABnzbd configured may have fusenet's grabs sent there. | Set each synced indexer's `downloadClientId` to the fusenet client's remote id. |
| m16 | G3, one-click grab | `Sabnzbd.GetItems` (lines 186-194) keeps every queue and history item whose category equals the app's. A UI grab into `tv` therefore appears in Sonarr's queue, and Sonarr tries to match and import it. | Document this as intended ("one category list"), and say so on the Search page. Or let a user pick a category the arrs do not watch. |

## What I checked and found sound

- **Real requests and the `/api` rule, verified from source:**
  - Sonarr builds every SABnzbd call as `{base}/api?mode=…&apikey=…&output=json`, with `addfile` as multipart part `name`, `application/x-nzb`, and `cat` and `priority` in the query (`SabnzbdProxy.cs`).
  - Homarr's Prowlarr test is `GET /api` with `X-Api-Key` and any JSON object (`prowlarr-integration.ts`), so row 3 serves it, and a wrong key gets 401.
  - Sonarr's caps request is `{BaseUrl}{ApiPath}?t=caps&apikey=` (`NewznabCapabilitiesProvider` line 44).
  - `err_no_mode` confirms row 4.
  - The order "`mode` first" makes a stray `t` harmless for SABnzbd clients.
- **Status strings.** `SabnzbdDownloadStatus.cs` has exactly the 16 names the plan lists. The queue mapping (Paused, Queued, Grabbing, Propagating) and the history mapping (Failed, with the disk-full Warning; Completed; else Downloading) match `Sabnzbd.cs` lines 77-157. The disk-full text is compared case-insensitively and must be equal, which the plan's exact string satisfies.
- **JSON types.**
  - `timeleft` splits into 3 or 4 integer parts (`SabnzbdQueueTimeConverter`).
  - `mb` and `mbleft` are `decimal`, `percentage` and `index` are `int`, and history `bytes` is `long` (`SabnzbdQueueItem`, `SabnzbdHistoryItem`). Json.NET reads the plan's quoted numbers.
  - `priority` goes through `Enum.TryParse` on the string (`SabnzbdPriorityTypeConverter`). A null history `storage` is safe (`OsPath` handles null).
- **Handoff.**
  - Sonarr remaps `storage`, then takes the topmost ancestor whose name equals `name` (lines 160-176). So the plan's "history `name` = folder" rule is right.
  - Remove: `del_files=1` with `archive=0` only for Failed, and Sonarr deletes a Completed folder itself first (lines 197-214). The plan's `del_files` must tolerate a folder that is already gone. HP4 implies this; state it.
- **Test sequence.** `version` (regex `\d+\.\d+\.(\d+|x)`; `"4.5.0"` passes); `get_config`; category exists; `dir` does not end in `*`; `Sorters` defaults to an empty list when absent; `history_retention_option: "all"` means "keeps history". All of these match the plan once m1 and M1 are fixed.
- **Retry.** `nzo_id` stability across restarts and from queue to history is the right contract. Sonarr never calls `retry` (no use in `Sabnzbd.cs`).
- **Grab path.**
  - Sonarr downloads the link with `AllowAutoRedirect` and no key, so the token-only link works.
  - 404 and 410 mean "release unavailable" (bad MAC 404, expired 410 and disabled 410 are all fine).
  - 429 with `Retry-After` backs off cleanly.
  - `"Request limit reached"` is matched by exact equality (`NewznabRssParser.cs` line 45). Error codes 100 to 199 mean a bad key.
- **Caps and paging.** Sonarr caches caps for 7 days (line 35) and sets its page size to `clamp(default, min(100, max), max)` (`Newznab.cs` lines 168-180). RSS stops on a short page, on an older date or on a seen `DownloadUrl` (lines 172-195). A link that changes per fetch (because of the token's `issued` time) only disables the URL shortcut; the date check still stops the sync, as with Prowlarr's links. Per-indexer pass-through of `offset` and `limit` is correct.
- **Hash linkage.** `JobId` is SHA-256 of the exact bytes (`crates/fusenet/src/ids.rs` lines 13-16). Sonarr, Radarr and Lidarr upload those bytes unchanged (m13), so linking a grab to a job by content is sound.
- **Feed link host.** Prowlarr builds links from the request's scheme and host (`NewznabController` line 63, `GetServerUrl`), as the plan's default does. That moves this from inferred to read.
- **Connect.** `/indexer` and `/downloadclient` are standard provider resources. `forceSave=true` on indexers is safe because the download-client test already proves Sonarr reaches `fusenet_url`.
- **Home Assistant.** It still pins `pysabnzbd==1.1.1` (`manifest.json`), so the research's HA requirements hold.
