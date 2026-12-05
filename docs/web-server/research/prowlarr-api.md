# Prowlarr API compatibility and indexer search

Goal (from the brief): one fusenet server that downloads like SABnzbd and searches indexers like Prowlarr, so that Sonarr, Radarr, Lidarr, Readarr, dashboards and mobile apps work against it unchanged. This file covers the Prowlarr half: what "Prowlarr API compatible" means on the wire, who calls what, how search and grab should work, and the hard problems.

## How this was researched

- Prowlarr source, `develop` at commit `a5cc0a70c556` (2026-12-03, version line 3.1.0), shallow clone at `/tmp/prowlarr-research/Prowlarr`. The OpenAPI spec is checked in at `src/Prowlarr.Api.V1/openapi.json` and is also published at https://prowlarr.com/docs/api/. Behaviour (dedup, limits, redirects, sync) comes from reading the C# source. Nothing was copied; paths and line numbers below are for the reviewer.
- Sonarr source, `develop` at commit `03f822c78293` (2026-11-22), clone at `/tmp/prowlarr-research/Sonarr`. Radarr's Newznab request generator was read on GitHub (`Radarr/Radarr` `develop`, `src/NzbDrone.Core/Indexers/Newznab/NewznabRequestGenerator.cs`).
- Newznab API text: the copy in the Torznab 1.3 draft, https://torznab.github.io/spec-1.3-draft/_sources/external/newznab/api.rst.txt (the old newznab.readthedocs.io page now returns 404). Torznab 1.3: https://torznab.github.io/spec-1.3-draft/_sources/torznab/Specification-v1.3.rst.txt.
- Third-party clients, read from their source: Homepage (`gethomepage/homepage` `src/widgets/prowlarr/`), Homarr (`homarr-labs/homarr` `packages/integrations/src/prowlarr/`), Heimdall (`linuxserver/Heimdall-Apps` `Prowlarr/Prowlarr.php`), Organizr (`causefx/Organizr` `api/homepage/prowlarr.php`), Notifiarr client (`Notifiarr/notifiarr` `pkg/apps/prowlarr.go`, `pkg/checkapp/starr.go`, `pkg/triggers/backups/`).
- NZBHydra2 source (`theotherp/nzbhydra2`, GPL-3.0 per its LICENSE file), clone at `/tmp/prowlarr-research/nzbhydra2`.
- Labels: **measured** means read in source or a spec. **Inferred** means reasoned from source. **Guess** means neither, for example closed-source apps.

License note: Prowlarr, Sonarr, Radarr and NZBHydra2 are GPL-3.0. Everything here is a wire contract (URLs, parameter names, XML and JSON shapes, status codes) or a behaviour description. The only data that compatibility tempts us to copy is covered in the section on indexer definitions.

---

## 1. Prowlarr's own REST API (`/api/v1`)

### 1.1 Auth (measured: `Prowlarr.Http/Authentication/*`, `NzbDrone.Host/Startup.cs`)

| Mechanism | Where | Notes |
| --- | --- | --- |
| `X-Api-Key: <key>` header | all `/api/*` and `/{id}/api`, `/{id}/download` | the main path for apps and dashboards |
| `?apikey=<key>` query | same | Newznab clients and the download links Prowlarr writes into RSS use this |
| `Authorization: Bearer <key>` | same | also accepted by the API-key handler |
| `?access_token=<key>` | `/signalr/messages` only | SignalR hub for the UI |
| Forms (cookie) login | UI, `/login` (GET, POST with `returnUrl`), `/logout` | default since v1. `AuthenticationRequired` can be `Enabled` or `DisabledForLocalAddresses` |
| External | UI | trusts a reverse proxy |
| Basic | enum value 1 is `[Obsolete]` | kept only so old configs migrate to Forms |
| `/ping` (GET and HEAD) | anonymous | health probe that returns `{"status":"OK"}` |

There is one API key, shared by every client. The key is a 32-character hex string.

### 1.2 Endpoint inventory (measured from `openapi.json`)

Every provider-style resource (`indexer`, `indexerproxy`, `applications`, `downloadclient`, `notification`) has the same shape, called **ProviderController** below:

`GET /x`, `GET /x/{id}`, `POST /x?forceSave=`, `PUT /x/{id}?forceSave=`, `DELETE /x/{id}`, `GET /x/schema`, `POST /x/test?forceTest=`, `POST /x/testall`, `POST /x/action/{name}`, plus `PUT /x/bulk` and `DELETE /x/bulk` for indexer, applications and downloadclient.

A provider resource is `{id, name, fields:[Field], implementationName, implementation, configContract, infoLink, message, tags:[int], presets:[...]}` plus per-type extras. Every setting travels in `fields[]`. A `Field` is `{order, name, label, unit, helpText, helpTextWarning, helpLink, value, type, advanced, selectOptions, selectOptionsProviderAction, section, hidden, privacy, placeholder, isFloat}`. This dynamic, schema-driven form system is the expensive part of Tier 3.

| Area | Endpoints | Key shapes |
| --- | --- | --- |
| Meta | `GET /api` returns `{current:"v1", deprecated:[]}`. `GET /ping` | |
| Indexers | ProviderController at `/api/v1/indexer`, plus `GET /api/v1/indexer/categories` (the standard category tree) | `IndexerResource` extras: `indexerUrls[]`, `legacyUrls[]`, `definitionName`, `description`, `language`, `encoding`, `enable`, `redirect`, `supportsRss`, `supportsSearch`, `supportsRedirect`, `supportsPagination`, `appProfileId`, `protocol` (`unknown`, `usenet` or `torrent`), `privacy` (`public`, `semiPrivate` or `private`), `capabilities{limitsMax, limitsDefault, categories[], supportsRawSearch, searchParams[], tvSearchParams[], movieSearchParams[], musicSearchParams[], bookSearchParams[]}`, `priority`, `downloadClientId`, `added`, `status`, `sortName` |
| Indexer status | `GET /api/v1/indexerstatus` | `[{id, indexerId, disabledTill, mostRecentFailure, initialFailure}]`. Only indexers that are currently failing appear |
| Indexer stats | `GET /api/v1/indexerstats?startDate&endDate&indexers&protocols&tags` | `{indexers:[{indexerId, indexerName, averageResponseTime, averageGrabResponseTime, numberOfQueries, numberOfGrabs, numberOfRssQueries, numberOfAuthQueries, numberOfFailedQueries, numberOfFailedGrabs, numberOfFailedRssQueries, numberOfFailedAuthQueries}], userAgents:[{userAgent, numberOfQueries, numberOfGrabs}], hosts:[{host, numberOfQueries, numberOfGrabs}]}`. Derived from history rows |
| Newznab proxy | `GET /{id}/api`, alias `GET /api/v1/indexer/{id}/newznab`. `GET /{id}/download`, alias `GET /api/v1/indexer/{id}/download` | section 2 |
| Search | `GET /api/v1/search?query&type&indexerIds&categories&limit&offset`. `POST /api/v1/search` (grab one). `POST /api/v1/search/bulk` (grab many) | `ReleaseResource`: `{id, guid, age, ageHours, ageMinutes, size, files, grabs, indexerId, indexer, subGroup, releaseHash, title, sortTitle, imdbId, tmdbId, tvdbId, tvMazeId, publishDate, commentUrl, downloadUrl, infoUrl, posterUrl, indexerFlags[], categories[], magnetUrl, infoHash, seeders, leechers, protocol, fileName, downloadClientId}` |
| Applications (app sync) | ProviderController at `/api/v1/applications` | extras `syncLevel` (`disabled`, `addOnly` or `fullSync`), `testCommand` |
| App profiles | `GET/POST /api/v1/appprofile`, `GET/PUT/DELETE /api/v1/appprofile/{id}`, `GET /api/v1/appprofile/schema` | `{id, name, enableRss, enableAutomaticSearch, enableInteractiveSearch, minimumSeeders}` |
| Download clients | ProviderController at `/api/v1/downloadclient`. `GET/PUT /api/v1/config/downloadclient` | Prowlarr's own grab targets, used only by its UI and `POST /api/v1/search` |
| Indexer proxies | ProviderController at `/api/v1/indexerproxy` | HTTP, SOCKS4/5, FlareSolverr |
| Notifications | ProviderController at `/api/v1/notification` | |
| Tags | `GET/POST /api/v1/tag`, `GET/PUT/DELETE /api/v1/tag/{id}`, `GET /api/v1/tag/detail[/{id}]` | `{id, label}` |
| History | `GET /api/v1/history?page&pageSize&sortKey&sortDirection&eventType&successful&downloadId&indexerIds`. `GET /api/v1/history/since?date&eventType`. `GET /api/v1/history/indexer?indexerId&eventType&limit` | `{id, indexerId, date, downloadId, successful, eventType, data{}}`, where `eventType` is one of `unknown`, `releaseGrabbed`, `indexerQuery`, `indexerRss`, `indexerAuth`, `indexerInfo` |
| Commands | `GET/POST /api/v1/command`, `GET/DELETE /api/v1/command/{id}` | `{name, ...}` body. Names include `ApplicationIndexerSync`, `CheckHealth`, `Backup` |
| System | `GET /api/v1/system/status`, `GET /api/v1/system/routes[/duplicate]`, `POST /api/v1/system/shutdown`, `POST /api/v1/system/restart`, `GET /api/v1/system/task[/{id}]` | status `{appName, instanceName, version, buildTime, isDebug, isProduction, isAdmin, isUserInteractive, startupPath, appData, osName, osVersion, isNetCore, isLinux, isOsx, isWindows, isDocker, mode, branch, databaseType, databaseVersion, authentication, migrationVersion, urlBase, runtimeVersion, runtimeName, startTime, packageVersion, packageAuthor, packageUpdateMechanism, packageUpdateMechanismMessage}` |
| Health | `GET /api/v1/health` | `[{id, source, type, message, wikiUrl}]` |
| Config | `GET/PUT /api/v1/config/host[/{id}]`, `/config/ui`, `/config/development`, `/config/downloadclient` | |
| Backup | `GET /api/v1/system/backup`, `DELETE /api/v1/system/backup/{id}`, `POST /api/v1/system/backup/restore/{id}`, `POST /api/v1/system/backup/restore/upload` | zip of `prowlarr.db` plus `config.xml` |
| Logs | `GET /api/v1/log` (paged), `GET /api/v1/log/file[/{filename}]`, `GET /api/v1/log/file/update[/{filename}]` | |
| Update | `GET /api/v1/update` | |
| Misc UI | `/api/v1/customfilter`, `/api/v1/filesystem`, `/api/v1/filesystem/type`, `/api/v1/localization[/options]`, `/login`, `/logout`, `/content/*`, `/` | |

### 1.3 SignalR (measured: `NzbDrone.Host/Startup.cs:286`, `Prowlarr.Http/REST/RestControllerWithSignalR.cs`)

The UI connects to the hub `/signalr/messages` with `access_token`. Controllers broadcast `{name: <resource>, body: {action: updated|deleted|sync, resource}}` on changes. No third-party client found uses it (inferred: none of the clients in section 3 reference it). fusenet should push its own UI updates through its own channel (SSE or WebSocket) and not emulate SignalR.

### 1.4 `/api/v1/search` details (measured: `Prowlarr.Api.V1/Search/SearchController.cs`, `NzbDrone.Core/IndexerSearch/ReleaseSearchService.cs`)

- `type` is `search`, `tvsearch`, `movie`, `music` or `book`. Default `search`.
- `indexerIds` takes ids, plus the magic values `-1` (all usenet) and `-2` (all torrent).
- `query` may carry tokens that are parsed into structured params: `{imdbid:..}`, `{tvdbid:..}`, `{tmdbid:..}`, `{tvmazeid:..}`, `{rid:..}`, `{doubanid:..}`, `{season:..}`, `{episode:..}`, `{year:..}`, `{genre:..}` for tvsearch; `{traktid:..}` for movie; `{artist|album|track|label:..}` for music; `{author|publisher|title:..}` for book.
- Results go into a 30-minute in-memory cache keyed `"{indexerId}_{guid}"`. `POST /api/v1/search` with body `{guid, indexerId, downloadClientId?}` looks the release up in that cache. On a miss it returns 404 "try searching again". It then sends the release to a configured download client. It returns 409 when the client rejects the release or when the fetch from the indexer fails. `POST /search/bulk` takes an array and skips failures.
- `downloadUrl` and `magnetUrl` in results are rewritten to Prowlarr proxy links (section 2.3).

---

## 2. The Newznab surface Prowlarr exposes

### 2.1 Per-indexer endpoint (measured: `Prowlarr.Api.V1/Indexers/NewznabController.cs`)

`GET /{id}/api?t=...&apikey=...` (alias `/api/v1/indexer/{id}/newznab`). Responses are `application/rss+xml`.

| Condition | HTTP | Body |
| --- | --- | --- |
| `t` missing | 400 | `<error code="200" description="Missing parameter (t)"/>` |
| `imdbid` not numeric after stripping `t` | 400 | `<error code="201" description="Incorrect parameter (imdbid)"/>` |
| unknown indexer | 404 | |
| indexer disabled | 410 | `<error code="410" .../>` |
| indexer in failure backoff | 429 + `Retry-After` | `<error code="429" description="Indexer is disabled till ..."/>` |
| user-set query limit reached | 429 + `Retry-After` | `<error code="429" description="User configurable Indexer Query Limit of N in last H hour(s) reached."/>` |
| unknown `t` | 400 | `<error code="202" description="No such function (x)"/>` |
| `t=caps` | 200 | the indexer's caps, re-serialized (2.4) |
| `t=search`, `tvsearch`, `movie`, `music` or `book` | 200 | RSS (2.5). Download links rewritten to `/{id}/download` |

`id = 0` is a test stub. `caps` returns every standard category with q, season and ep, and any search returns one fake "Test Release". **Prowlarr has no aggregate Newznab endpoint** (measured). Every app gets one indexer entry per Prowlarr indexer.

Accepted query params (from `NewznabRequest`): `t, q, cat, imdbid, tmdbid, extended, limit, offset, minage, maxage, minsize, maxsize, rid, tvmazeid, traktid, tvdbid, doubanid, season, ep, album, artist, label, track, year, genre, author, title, publisher` (plus internal `configured, source, host, server`).

Prowlarr's search behaviour for these (measured, `ReleaseSearchService.cs` and `Newznab/NewznabRequestGenerator.cs`):

- It passes `limit` and `offset` straight through to the upstream indexer, so the client drives paging. It does not cache upstream responses for Newznab.
- Each id param is forwarded only if the upstream caps advertise it. If **no** id param survives, it falls back to `t=search&q=...`. This is the "Sphinx garbage" workaround, applied to movie, music and book only. For TV it keeps `season`/`ep` even when it has no id and no q.
- After fetching, it filters results by category (expanded to subcats), `minage`, `maxage`, `minsize` and `maxsize`.
- Dedup is by exact `guid` only, keeping the copy with the best (lowest) indexer priority. It does no sorting; order is the upstream order concatenated across indexers.
- `Settings.AdditionalParameters` is appended verbatim to the upstream query.

### 2.2 Limits and backoff (measured: `Indexers/IndexerLimitService.cs`)

Per indexer there is an optional `QueryLimit` and `GrabLimit` per `LimitsUnit` (hour or day). Both are counted from the history table (`IndexerQuery`/`IndexerRss` rows for queries, `ReleaseGrabbed` for grabs). `Retry-After` is computed from the oldest event in the window. A separate failure backoff (`IndexerStatusService`) sets `disabledTill` with escalating periods. Neither Prowlarr nor Sonarr reads the `<newznab:apilimits>` element that nZEDb and NNTmux indexers emit. NZBHydra2 does read it (section 7).

### 2.3 Download proxy (measured: `NewznabController.GetDownload`, `Download/DownloadMappingService.cs`)

The rewritten link is `{server}{urlBase}/{indexerId}/download?apikey={prowlarrKey}&link={base64url(DataProtection.Protect(upstreamUrl))}&file={urlencoded title}`.

The link is stateless. The upstream URL is encrypted with ASP.NET data protection, so it is not a DB lookup and stays valid as long as the key ring survives. That matters because Sonarr can grab hours or days later: delay profiles and pending releases keep the URL around.

On GET, it applies the same 410 and 429 checks, plus the grab limit. Then:

- **Usenet indexers always get `301 Moved Permanently` to the upstream URL**, and the grab is recorded. Prowlarr never touches NZB bytes for usenet. The upstream URL, which carries the indexer's API key, therefore reaches the client.
- Torrent indexers proxy the bytes unless "redirect" is on. If the bytes are a magnet, the response is a 301 to the magnet URI.
- On upstream errors it returns 410 (release unavailable), 429 with `Retry-After` (upstream 429), or 500.

### 2.4 Caps XML Prowlarr emits (measured: `Indexers/IndexerCapabilities.cs:451`)

```xml
<caps>
  <server title="Prowlarr"/>
  <limits default="100" max="100"/>                      <!-- only if known -->
  <searching>
    <search       available="yes" supportedParams="q"/>  <!-- + searchEngine="raw" if supportsRawSearch -->
    <tv-search    available="yes" supportedParams="q,season,ep,imdbid,tvdbid,rid,tvmazeid,tmdbid"/>
    <movie-search available="yes" supportedParams="q,imdbid,tmdbid"/>
    <music-search available="no"  supportedParams="q"/>
    <audio-search available="no"  supportedParams="q"/>  <!-- duplicate of music-search for old clients -->
    <book-search  available="no"  supportedParams="q"/>
  </searching>
  <categories>
    <category id="5000" name="TV"><subcat id="5040" name="TV/HD"/>...</category>
    <category id="100123" name="indexer-specific"/>      <!-- custom cats at 100000 + site id -->
  </categories>
  <tags><tag name="..." description="..."/></tags>
</caps>
```

What clients read from caps (measured: Sonarr `Indexers/Newznab/NewznabCapabilitiesProvider.cs`, cached 7 days; Prowlarr also caches upstream caps for 7 days):

- `limits@max` and `limits@default` set the page size (Sonarr: `min(100, max)`).
- `searching/*@available` and `@supportedParams` decide which params are sent.
- `@searchEngine` is `raw` or `sphinx`; it changes how Sonarr builds title queries.
- Any `tv-search@supportedParams` makes Sonarr set `SupportsAggregateIdSearch`. **Sonarr then sends all known ids in one request** (`tvdbid&imdbid&rid&tvmazeid&tmdbid`, `NewznabRequestGenerator.cs:522`).
- `categories` drive the category picker. The Sonarr indexer test (`Newznab.cs:114`) fails unless `search` supports `q`, or `tv-search` supports one of q, tvdbid or rid **and** both season and ep.

### 2.5 RSS Prowlarr emits (measured: `IndexerSearch/NewznabResults.cs`)

`<rss version="1.0" xmlns:atom xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/">` (the Torznab namespace for torrent indexers) contains `<channel><atom:link rel="self"/><title>Prowlarr</title>` and items like this:

```xml
<item>
  <title/> <description/> <guid/>                 <!-- guid and link/enclosure are mandatory -->
  <prowlarrindexer id="12" type="private">NZBgeek</prowlarrindexer>   <!-- non-standard -->
  <comments>infoUrl</comments>
  <pubDate>Sat, 14 Mar 2015 17:10:42 -0400</pubDate>   <!-- RFC 822, zone without colon -->
  <size>123</size> <link>proxyUrl</link> <category>5040</category>...
  <enclosure url="proxyUrl" length="123" type="application/x-nzb"/>
  <newznab:attr name="category" value="5040"/>...
  <newznab:attr name="tag|language|subs|genre|rageid|tvdbid|imdb(7-digit)|tmdbid|traktid|tvmazeid|doubanid|files|grabs|year|author|booktitle|artist|album|label|track|coverurl" .../>
</item>
```

Prowlarr omits `<newznab:response offset total>`. Sonarr does not need it: paging stops when a page holds fewer items than the page size (measured: `HttpIndexerBase.IsFullPage`). Invalid XML control characters are stripped from text.

### 2.6 Newznab spec essentials (measured: spec text cited above)

- Functions: `caps` and `search` are mandatory. Optional: `tvsearch`, `movie`, `music`, `book`, `details`, `getnfo`, `get` (download NZB by id), `register`, cart functions, `comments`. An unsupported optional function returns error 203.
- Common params: `apikey, q, cat (comma list), limit, offset (0-based), maxage (days), minsize, maxsize, extended=1 (all attrs), attrs=, o=xml|json, del=1, group=, sort=cat|name|size|files|stats|posted_asc|desc`. TV: `rid, tvdbid, tvmazeid, season, ep`. Movie: `imdbid` (7 digits, no `tt`), plus `tmdbid` in practice.
- Errors arrive as **HTTP 200** with `<error code description/>` per spec. Codes: 100 bad credentials, 101 suspended, 102 not authorized, 103 to 107 registration, 200 missing param, 201 bad param, 202 no such function, 203 function not available, 300 no such item, 900 unknown, 910 API disabled. In practice "Request limit reached" (often code 500 or 429) is what Sonarr and Prowlarr string-match to recognise the API limit (`NewznabRssParser.cs`). Prowlarr deviates from the spec by sending real 4xx statuses alongside the error XML; clients accept both.
- `newznab:attr` names in the spec: `size, category, guid, files, poster, group, team, grabs, password (0/1/2), comments, usenetdate, nfo, info, year, season, episode, rageid, tvtitle, tvairdate, video, audio, resolution, framerate, language, subs, imdb, imdbscore, imdbtitle, imdbtagline, imdbplot, imdbyear, imdbdirector, imdbactors, genre, artist, album, publisher, tracks, coverurl, backdropcoverurl, review, booktitle, publishdate, author, pages`. Sonarr also reads `tvdbid, tvmazeid, prematch, haspretime, nuked`.
- Standard category tree (the numbers every client hardcodes; Prowlarr `NewznabStandardCategory.cs`): 0000 Other (0010 Misc, 0020 Hashed); 1000 Console (1010 NDS, 1020 PSP, 1030 Wii, 1040 XBox, 1050 XBox 360, 1060 Wiiware, 1070 XBox 360 DLC, 1080 PS3, 1090 Other, 1110 3DS, 1120 PS Vita, 1130 WiiU, 1140 XBox One, 1180 PS4); 2000 Movies (2010 Foreign, 2020 Other, 2030 SD, 2040 HD, 2045 UHD, 2050 BluRay, 2060 3D, 2070 DVD, 2080 WEB-DL, 2090 x265); 3000 Audio (3010 MP3, 3020 Video, 3030 Audiobook, 3040 Lossless, 3050 Other, 3060 Foreign); 4000 PC (4010 0day, 4020 ISO, 4030 Mac, 4040 Mobile-Other, 4050 Games, 4060 Mobile-iOS, 4070 Mobile-Android); 5000 TV (5010 WEB-DL, 5020 Foreign, 5030 SD, 5040 HD, 5045 UHD, 5050 Other, 5060 Sport, 5070 Anime, 5080 Documentary, 5090 x265); 6000 XXX (6010 DVD, 6020 WMV, 6030 XviD, 6040 x264, 6045 UHD, 6050 Pack, 6060 ImageSet, 6070 Other, 6080 SD, 6090 WEB-DL); 7000 Books (7010 Mags, 7020 EBook, 7030 Comics, 7040 Technical, 7050 Other, 7060 Foreign); 8000 Other (8010 Misc, 8020 Hashed). Site-specific categories are numbered 100000 and up. These numbers are an interoperability fact, not creative text, so encoding them is safe.

---

## 3. Who calls what

### 3.1 Prowlarr pushes indexers into the apps (measured: `NzbDrone.Core/Applications/*`)

```mermaid
sequenceDiagram
  participant P as Prowlarr
  participant S as Sonarr (/api/v3)
  participant I as Upstream indexer
  P->>S: GET /api/v3/system/status (X-Api-Key) on test
  P->>S: GET /api/v3/indexer/schema
  P->>S: GET /api/v3/indexer (find existing "(Prowlarr)" entries)
  P->>S: POST /api/v3/indexer?forceSave=true  {Newznab, baseUrl=http://prowlarr:9696/{id}/, apiPath=/api, apiKey=PROWLARR_KEY, categories, ...}
  Note over S: later, every RSS sync / search
  S->>P: GET /{id}/api?t=caps
  S->>P: GET /{id}/api?t=tvsearch&cat=5000,...&extended=1&apikey=K&offset=0&limit=100
  P->>I: GET upstream api?t=tvsearch...&apikey=INDEXER_KEY
  S->>P: GET /{id}/download?apikey=K&link=...&file=...
  P-->>S: 301 Location: upstream NZB URL
  S->>I: GET NZB (follows redirect), validates XML
  S->>SAB: POST /api?mode=addfile (NZB bytes)
```

- **Targets and API roots:** Sonarr `/api/v3`, Radarr `/api/v3`, Lidarr `/api/v1`, Readarr `/api/v1`, Whisparr, Mylar, LazyLibrarian (`Applications/*`). Readarr upstream was retired in 2025 (guess, from memory; check before investing in it).
- **Settings per app:** `prowlarrUrl`, `baseUrl` (app URL), `apiKey` (app key), `syncCategories` (defaults: Sonarr 5000, 5010, 5020, 5030, 5040, 5045, 5050, 5090 plus anime 5070; Radarr 2000 to 2090; Lidarr 3000, 3010, 3030, 3040, 3050, 3060; Readarr 3030 plus 7000 to 7060), `syncLevel`, and tags that scope which indexers go to which app.
- **Pushed entry:** `name: "{indexer} (Prowlarr)"`, `implementation: Newznab|Torznab`, `enableRss`, `enableAutomaticSearch` and `enableInteractiveSearch` (from the app profile AND `indexer.enable`), `priority`, and fields taken from the app's own `/indexer/schema`, filtered to `baseUrl, apiPath, apiKey, categories, animeCategories, animeStandardFormatSearch` (plus torrent seed fields, and `additionalParameters` on some apps). Categories are the intersection of the sync categories with the indexer's caps. An indexer that lacks TV or basic search, or whose caps share no category with the app, is skipped for that app.
- **Matching existing entries:** remote entries are matched by `baseUrl` starting with `prowlarrUrl` (or `apiKey` == Prowlarr key) and a regex `/(\d{1,3})(/api)?/?$` that extracts the Prowlarr indexer id. `fullSync` overwrites the remote fields and deletes remote entries for removed indexers. `addOnly` never updates.
- **Triggers:** indexer add, update, bulk-update or delete; application add or update; API key change; and a scheduled `ApplicationIndexerSync` every 6 hours (`Jobs/TaskManager.cs`).

### 3.2 What Sonarr and Radarr do with a Newznab entry (measured, Sonarr; Radarr read on GitHub)

- **On save:** the indexer test runs `t=caps`, validates search params (2.4), then fetches the first RSS request and **fails if it returns zero items** ("No results in configured categories"). Error XML codes 100 to 199 mean a bad API key; "Request limit reached" means the API limit.
- **RSS sync (default every 15 min, per app):** Sonarr sends `t=tvsearch&cat=<cats+anime>&extended=1&apikey&offset=0&limit=100` with no q. Radarr sends `t=movie&cat=...`. Sonarr pages `offset += 100` up to 30 pages and stops when it reaches the last release it saw (`PublishDate` older, or the same `DownloadUrl`), when a page is short, or at 1000 results.
- **Searches:** tier 1 is an id search (`tvsearch&tvdbid=..&imdbid=..&rid=..&tvmazeid=..&tmdbid=..&season=..&ep=..`, or `movie&tmdbid=..&imdbid=..`). Tier 2, a title search (`q=Title&season&ep`), runs only if tier 1 returns nothing. Daily shows use `season=YYYY&ep=MM/DD`. Anime uses `t=search&q=Title+NN`. Season 0 is sent as `00`.
- **Item parsing:** it needs title, a download URL (enclosure `url` with an NZB MIME type, else `<link>`), and a size (`newznab:attr size`, else enclosure length). Otherwise the item is rejected. It reads `usenetdate` (falling back to `pubDate`), `tvdbid`, `rageid`, `imdb`, `tvmazeid`, `grabs`, `nuked`, `prematch`/`haspretime`.
- **Backoff:** HTTP 429 with `Retry-After`, or `RequestLimitReachedException`, makes Sonarr disable the indexer until the retry time. Other failures escalate its own backoff.
- **Grab:** Sonarr GETs the download URL itself (`AllowAutoRedirect = true`, rate-limited per indexer). It validates the NZB (root `<nzb>` with at least one `<file>`; an `<error code description>` root is reported as an indexer error). Then it **uploads the bytes to SABnzbd with `mode=addfile`** (`Download/UsenetClientBase.cs`, `Clients/Sabnzbd/SabnzbdProxy.cs:48`). Sonarr never uses `addurl` for SABnzbd.

### 3.3 Who reads `/api/v1/*`

| Client | Endpoints | Source and label |
| --- | --- | --- |
| Prowlarr web UI | everything plus SignalR | measured |
| Homepage widget | `GET /api/v1/indexerstats?apikey=` (sums `numberOfGrabs`, `numberOfQueries`, `numberOfFailedGrabs`, `numberOfFailedQueries`). `GET /api/v1/indexer` is mapped but not rendered | measured, `src/widgets/prowlarr/` |
| Homarr | `GET /api` (test: any JSON object), `GET /api/v1/system/status` (`version`), `GET /api/v1/indexer` (zod-checks `id, name, enable, indexerUrls[]`), `GET /api/v1/indexerstatus` (`indexerId`), `POST /api/v1/indexer/testall`. Header `X-Api-Key` | measured, `prowlarr-integration.ts`, `prowlarr-types.ts` |
| Heimdall enhanced app | `GET /api/v1/indexer`, `GET /api/v1/indexerstatus` (counts enabled and failing), `?apikey=` | measured, `Prowlarr/Prowlarr.php` |
| Organizr homepage | `GET /api/v1/search?apikey&query=` (also its connection test), `POST /api/v1/search {guid, indexerId}` (grab) | measured, `api/homepage/prowlarr.php` |
| Notifiarr client | `GET /api/v1/system/status`; notification CRUD (`/api/v1/notification` GET, PUT, POST) to install itself as a webhook; backup list and **downloads backup zips to check SQLite corruption** | measured, `pkg/apps/prowlarr.go`, `pkg/checkapp/starr.go`, `pkg/triggers/backups/` |
| nzb360 (Android, closed source) | Prowlarr tab: search with filters by protocol, indexer, grabs and size; grab; indexer list and stats | guess from release notes; endpoints likely `/api/v1/search` GET and POST, `/indexer`, `/indexerstats`, `/system/status` |
| LunaSea | no Prowlarr module found; it searches Newznab indexers directly. The project has been unmaintained since about 2023 | guess |
| Overseerr, Jellyseerr, Recyclarr, Unpackerr | none; they talk to Sonarr, Radarr or SAB only | inferred |
| Buildarr (prowlarr plugin), Terraform `devopsarr/prowlarr`, pyarr, golift `starr` | full management CRUD | inferred from library scope |
| cross-seed, autobrr, qBittorrent search plugin | Torznab `/{id}/api` only (torrent) | inferred |

### 3.4 Matrix: endpoint by client, with the tier it implies

| Endpoint | *arr apps | Homepage | Homarr | Heimdall | Organizr | Notifiarr | nzb360 (guess) | Prowlarr UI | Tier |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `/{id}/api?t=caps` and search fns | yes | | | | | | | | **1** |
| `/{id}/download` | yes | | | | | | | yes | **1** |
| `/api/v1/indexer/{id}/newznab` (alias) | rare | | | | | | | | 1 |
| aggregate `…/api` (fusenet addition) | optional | | | | | | | | 1 (new) |
| `GET /api` | | | yes | | | | | | 2 |
| `/ping` | | | | | | | likely | yes | 2 |
| `GET /api/v1/system/status` | | | yes | | | yes | yes | yes | 2 |
| `GET /api/v1/indexer` | | (mapped) | yes | yes | | | yes | yes | 2 |
| `GET /api/v1/indexerstatus` | | | yes | yes | | | likely | yes | 2 |
| `GET /api/v1/indexerstats` | | yes | | | | | likely | yes | 2 |
| `GET /api/v1/search` | | | | | yes | | yes | yes | 2 |
| `POST /api/v1/search` (+`/bulk`) | | | | | yes | | yes | yes | 2 |
| `POST /api/v1/indexer/testall` | | | yes | | | | | yes | 2 |
| `GET /api/v1/health`, `/history`, `/tag` | | | | | | | likely | yes | 2 |
| `/api/v1/notification` CRUD | | | | | | yes | | yes | 3 |
| `/api/v1/system/backup` | | | | | | yes | | yes | 3 (do not fake) |
| indexer/app/downloadclient/proxy CRUD, schema, test, `/applications`, `/appprofile`, `/config/*`, `/command`, `/log`, `/update`, SignalR | | | | | | | | yes | 3 |

**Tier 1 (must ship):** per-indexer Newznab plus download proxy, Prowlarr-shaped, so any *arr app pointed at `http://fusenet:PORT/{id}/` with `apiPath=/api` and fusenet's API key works unchanged. Also the aggregate endpoint as a fusenet extension.

**Tier 2 (ship with the web UI):** read-only plus search and grab JSON (`/api`, `/ping`, `system/status`, `indexer` GET, `indexerstatus`, `indexerstats`, `search` GET and POST, `indexer/testall`, `health`, `history`, `tag` GET). This covers every dashboard and mobile app found. The response shapes must match field names and types exactly. Unknown fields can carry neutral defaults, for example `isNetCore: false` and `databaseType: "sqLite"`. What `appName` should say is open question 3.

**Tier 3 (do not build):** full management parity, meaning the provider schema and `fields[]` forms, Cardigann, proxies, app profiles, backups, and the Prowlarr DB format. Its only consumers are Prowlarr's own UI and config-as-code tools, which a user replacing Prowlarr would rewrite against fusenet's native API anyway.

---

## 4. Indexer definitions and what a usenet-only product needs

Measured from `NzbDrone.Core/Indexers/Definitions/`:

- **Usenet indexers in Prowlarr are exactly four implementations**, all built-in C#:
  1. **Generic Newznab** (`Newznab/Newznab.cs`) with 18 presets that are just name, URL and default categories (`Newznab.cs:94-112`): abNZB, altHUB, AnimeTosho (Usenet), DOGnzb, DrunkenSlug, GingaDADDY, Miatrix, Newz69, NinjaCentral, Nzb.life, NZBCat, NZBFinder, NZBgeek, NzbNoob, NZBNDX, NzbPlanet, NZBStars, Tabula Rasa (`apiPath=/api/v1/api`). Settings: `baseUrl, apiPath (default /api), apiKey, additionalParameters, vipExpiration, baseSettings{queryLimit, grabLimit, limitsUnit, queryTimeout}`, plus optional manual caps.
  2. **NzbIndex** (`NzbIndex.cs`): a public JSON API (`/api/search?...&key=`), with downloads at `/api/download/{id}.nzb`. Not Newznab.
  3. **BinSearch** (`BinSearch.cs`): a public site, **HTML scraping** with AngleSharp. Not Newznab.
  4. **Headphones VIP** (`Headphones/`): music-only, Newznab plus HTTP Basic auth.
- **Cardigann (YAML) is torrent-only:** `class Cardigann : TorrentIndexerBase` (measured). Prowlarr fetches the YAML definitions at runtime from `https://indexers.prowlarr.com/{branch}/12` (`IndexerVersions/IndexerDefinitionUpdateService.cs`). The `Prowlarr/Indexers` GitHub repo shows no license file (checked on GitHub). A usenet-only fusenet needs **none of it**, which removes the main licensing question.
- **So generic Newznab covers essentially every usenet indexer** (verified: every private usenet indexer in Prowlarr is a Newznab preset). The preset list is a convenience (name, URL, apiPath, default categories), not a definition. Those are public facts any user can type in; fusenet should write its own list. Known quirks (from NZBHydra2's special cases and Prowlarr's request generator):
  - DOGnzb returns an unreliable `total`: always 100 while more pages exist (`nzbhydra2 …/indexers/DogNzb.java:29`). Page on "short page", never on `total`.
  - NZBgeek: a movie search with a query should go out as `t=search` (`NzbGeek.java:17`).
  - Sphinx-backed indexers return garbage for id-less `t=movie|tvsearch` without q. Fall back to `t=search&q=`.
  - NNTmux treats `season=0` as null. Send `00`, as Sonarr does.
  - Tabula Rasa uses a non-default `apiPath`.
  - Some indexers expose `<newznab:apilimits apicurrent apimax grabcurrent grabmax apioldesttime graboldesttime/>` (nZEDb and NNTmux). Read it when present.
- **Non-Newznab usenet search sites** (public, keyless): NZBIndex (JSON API), BinSearch (HTML), NZBKing (HTML; NZBHydra2 only), plus defunct or rare ones in NZBHydra2 (Anizb, WtfNzb). Recommendation: v1 ships generic Newznab only. NZBIndex can come later because it has a JSON API. Skip scrapers (BinSearch, NZBKing), since site changes break them and they serve raw binary posts that *arr apps parse poorly.

---

## 5. Scope recommendation: usenet only

**Recommendation:** search covers Newznab (usenet) indexers only. Torznab and torrent indexers are out of scope, with no pass-through either: no magnet hand-off and no torrent client integration. Pass-through would need a Torznab parser, a Cardigann engine (the actual value of Prowlarr for torrents; GPL C# plus 500+ YAML files of unclear license), FlareSolverr proxies, seed-ratio sync fields and download-client plumbing for qBittorrent, Transmission and others. That is a second product.

What breaks for a user who replaces Prowlarr (inferred):

| User setup | Outcome |
| --- | --- |
| Usenet only | full replacement |
| Usenet + torrents | keep Prowlarr (or Jackett) for torrents and **delete the usenet indexers from Prowlarr**, or Sonarr gets duplicates. Both can push into the same Sonarr: Prowlarr's sync only touches entries whose `baseUrl` starts with its own URL, so fusenet's entries are safe from Prowlarr's `fullSync` deletes (measured: `Sonarr.cs:98-112`) |
| Dashboards (Homepage, Homarr) pointed at Prowlarr | they show only usenet indexers when repointed at fusenet |
| Organizr / nzb360 Prowlarr search | usenet results only |
| `indexerIds=-2` (all torrent) | returns `[]` |

Product framing: "fusenet replaces Prowlarr for usenet." That matches the product and the benchmark story.

---

## 6. Wiring Sonarr and Radarr to one server

### 6.1 Recommended layout

```mermaid
flowchart LR
  subgraph fusenet[fusenet server :PORT, one API key]
    N1["/{id}/api  per-indexer Newznab (Prowlarr-shaped)"]
    NA["/newznab/api  aggregate (fusenet extension)"]
    DL["/{id}/download  NZB proxy + grab accounting"]
    SAB["/api?mode=...  /sabnzbd/api  SABnzbd API"]
    V1["/api/v1/*  Prowlarr REST tier 2"]
    Q[(download queue)]
  end
  Sonarr -- RSS/search --> N1
  Sonarr -- grab GET --> DL
  Sonarr -- mode=addfile --> SAB
  SAB --> Q
  DL -- fetch NZB, cache by hash --> Idx[(upstream indexers)]
  N1 --> Idx
  fusenet -. app sync push .-> Sonarr
```

- **Indexers in the apps:** per-indexer endpoints are the default, created by an **app-sync push** (below). This preserves everything the apps do per indexer: their own priority, backoff and status, history attribution, and the "indexer X failed" health messages. It is also exactly what Prowlarr users already have. The aggregate endpoint is a convenience for manual setups and for tools that take one Newznab URL (NZB360's direct Newznab search, LunaSea, scripts).
- **Download client in the apps:** one SABnzbd client pointing at the same host, port and API key. Category mapping is still needed on the *arr side (Sonarr sends `cat=tv`), but there is no Prowlarr-to-downloader category mapping, which is what the operator meant.

### 6.2 Should fusenet implement app-sync push? Yes, Tier 1.5

It is cheap and it is the migration path. Implement only `GET /api/v3/system/status` (test), `GET /api/v3/indexer/schema`, `GET /api/v3/indexer`, `POST` and `PUT /api/v3/indexer[/{id}]?forceSave=true`, and `DELETE /api/v3/indexer/{id}` for Sonarr and Radarr (Lidarr and Readarr use `/api/v1`). Only `fullSync` and `disabled` are needed; `addOnly` adds little. Read the target app's schema at runtime and fill only the six Newznab fields listed in 3.1. That avoids hardcoding the app's field set.

Use the same id regex shape (`{base}/{id}/` with `apiPath=/api`) so that:

1. **Migration from Prowlarr keeps working without touching Sonarr:** import Prowlarr's indexers with their ids (the user's backup has `prowlarr.db`, where the `Indexers` table holds `Implementation='Newznab'` and `Settings` JSON with `baseUrl, apiPath, apiKey, baseSettings`). fusenet then listens on 9696, or the sync rewrites `baseUrl` on existing "(Prowlarr)" entries. A Prowlarr importer is the highest-leverage migration feature in this area (inferred).
2. fusenet can adopt existing entries it previously pushed.

Run the sync on indexer change, on app change and every 6 hours, idempotently: diff the desired state against the remote state, then converge.

### 6.3 One-click download from fusenet's own UI, and the download proxy

The bytes path: fusenet should **proxy, not redirect**. This differs from Prowlarr, which always redirects for usenet, and matches NZBHydra2's default `nzbAccessType: PROXY` (`baseConfig.yml:280`).

1. Resolve the release's upstream URL from a server-side `release` row keyed `(indexer_id, guid)`, written when search results are served. Keep rows for at least 30 days because Sonarr's delay profiles and pending releases grab late. The download link carries an opaque, HMAC-signed token (`hmac` and `sha2` are already workspace deps), not the upstream URL, so indexer API keys never reach clients.
2. Before fetching: enforce the per-indexer grab limit and the failure backoff. On refusal return `429 + Retry-After` with Newznab error XML, which is what Sonarr parses.
3. Fetch with redirects followed (at most 5; refuse non-http(s) schemes; total timeout about 30 s), the indexer's API key, and a configurable `User-Agent`.
4. Validate with `fusenet-nzb`. Treat an `<error code=...>` body as an upstream error: map codes 100 to 199 to 401 or 403, "limit" to 429, everything else to 502. An empty or invalid NZB gets 422. Record success or failure in history (this feeds `numberOfGrabs` and `numberOfFailedGrabs`).
5. Cache the bytes under a content hash (SHA-256) for about 24 h. **When Sonarr then posts those same bytes to `mode=addfile`, match the hash to attach indexer, guid and title metadata to the queue job.** That gives per-indexer success and failure stats and lets fusenet report a failed download back to the indexer in the future. No Prowlarr-to-SAB category mapping is needed.
6. From the fusenet UI, one click runs steps 1 to 4 and then enqueues directly (no HTTP round-trip through its own SAB API). The category is chosen in the UI, defaulting from the result's Newznab category through a fixed map (5xxx to tv, 2xxx to movies, 3xxx to audio, 7xxx to books), overridable.
7. Keep a redirect mode per indexer (Prowlarr parity) for users who want fusenet out of the bytes path. It is off by default.

---

## 7. NZBHydra2 as a second reference (measured: `nzbhydra2/core/...`)

| Feature | NZBHydra2 behaviour | Worth having? |
| --- | --- | --- |
| External API | one aggregate `/api` and `/rss`, plus `/api/{indexerName}`; torznab at `/torznab/api`; NZBs via `/getnzb/api/...` (`ExternalApi.java:147`) | yes, our aggregate endpoint |
| Dedup | groups by normalized title. Two results from **different** indexers are duplicates if poster or group match (when known), the age difference is ≤ `duplicateAgeThreshold` (2 h), and the size difference is ≤ `duplicateSizeThresholdInPercent` (1 %) (`DuplicateDetector.java`, `baseConfig.yml:386`). The UI shows duplicates folded | yes for the UI and the aggregate; it is much better than Prowlarr's exact-guid dedup, because cross-indexer guids never match |
| Indexer status | escalating temporary disable 5, 15, 30, 60, 180 min; permanent disable on auth errors (`Indexer.java:68,407`) | yes |
| API and grab limits | per-indexer hit and download limits with a reset time; **reads `<newznab:apilimits>`** to learn the real counts (`Newznab.java:489`) | yes |
| ID conversion | converts between imdb, tmdb, tvdb, tvmaze and trakt, and generates a title query when an indexer lacks id support (`SearchRequestIdConverter.java`, `QueryGenerator.java`; needs TMDB and TVmaze lookups) | later. Sonarr and Radarr already fall back to title tiers |
| Caching | search results cached; RSS cache time configurable; `loadLimitInternal: 100` per page for UI searches | yes, short TTL |
| Filters | forbidden and required words, regex, groups, posters; per-category min and max size and age; `ignorePassworded`; `removeTrailing` title cleanup list | some (size, age, forbidden words). Keep it small |
| Stats | response times, results and unique-result share per indexer, downloads per indexer and per user agent, NZB age at download | yes; this is a superset of Prowlarr `indexerstats` |
| Downloader feedback | updates NZB status from downloaders; `fallbackForFailed` | free for fusenet because it is the downloader |
| User-agent tagging | maps the client User-Agent to Sonarr, Radarr and so on for stats | yes. Prowlarr does the same (`source` in history) |

---

## 8. Hard problems, ranked, with recommended resolutions

1. **URL namespace collisions on one port.** SABnzbd's API is `/api?mode=...` (and `/sabnzbd/api`). Prowlarr has `GET /api` (version JSON that Homarr tests), `/api/v1/*`, and Newznab at `/{id}/api?t=...`. An aggregate Newznab at `/api?t=` would collide with SAB.
   **Resolution:** one router with a fixed dispatch table. `/api` and `/sabnzbd/api` go to SAB when `mode` is present, and to the Prowlarr `{current:"v1",deprecated:[]}` JSON when neither `mode` nor `t` is present. `/api/v1/**` is Prowlarr REST. `/{id:int}/api` and `/{id:int}/download` are per-indexer Newznab. The aggregate lives at `/newznab/api` (base URL `http://host:port/newznab`, `apiPath=/api`). Write one table test that pins every route.
2. **Download links must outlive caches but must not leak indexer keys.** Prowlarr uses stateless encrypted links and 301s to the upstream, which leaks the indexer key to the app.
   **Resolution:** an HMAC-signed opaque token plus a server-side `release` table (30-day retention; vacuum by age). Proxy the bytes (6.3). Return a Newznab error with 410 when a row has expired.
3. **API-limit economics.** With per-indexer endpoints, every app's 15-minute RSS sync costs one upstream hit per app per indexer (about 192 a day per app per indexer), which blows small daily caps. Prowlarr has this problem too.
   **Resolution:** per-indexer query and grab limits counted from fusenet's own history plus `<newznab:apilimits>` when present. Add a short shared upstream response cache (about 5 min, keyed on the exact upstream URL minus apikey) so that identical requests from several apps or retries reuse one hit. Return 429 with `Retry-After` so the apps back off gracefully. Coalescing different-category RSS requests across apps can come later.
4. **Aggregate endpoint semantics (paging, RSS gaps, ids).** Sonarr pages by offset until a short page. Its RSS gap detection assumes a time-ordered feed. Its id tier sends all ids with no q.
   **Resolution:** the aggregate fans out per indexer with only the ids that indexer's caps support. It **skips** indexers that support none of them when there is no q, because sending id-less `tvsearch` returns garbage and burns hits. Merge, apply Hydra-style fuzzy dedup, sort by `usenetdate`/`pubDate` descending, and cache the merged list for 10 min under the request minus offset and limit. Serve slices with `<newznab:response offset total>`. Fetch deeper upstream pages lazily, only from indexers whose last page was full. Document that the aggregate trades per-indexer status in the apps for simplicity. Per-indexer stays the synced default.
5. **Caps fidelity per indexer.** Apps cache caps for 7 days and choose request shapes from them.
   **Resolution:** fetch upstream caps on add and every 24 h and store them. Re-emit them verbatim per indexer: categories, limits, `searchEngine`, and supportedParams including `audio-search` duplicated from `music-search`. The aggregate emits the union of params and categories and `limits max=100 default=100`. The aggregate and any indexer must return at least one item for an id-less RSS query, or Sonarr's "Test" fails.
6. **Tier 2 JSON shape fidelity.** Clients zod-check or deserialize strictly (Homarr validates `indexerUrls` as an array of strings, and its integration test needs `GET /api` to return an object).
   **Resolution:** generate the Tier 2 response structs from `openapi.json` field names (by hand-written Rust types plus a test that diffs our JSON keys against the OpenAPI schema, which is data and not code). Fill unknown fields with typed defaults. Golden tests per client in section 3.3.
7. **Migration from Prowlarr.** Users have "(Prowlarr)" entries in each app that point at `prowlarr:9696/{id}/`.
   **Resolution:** a Prowlarr backup importer that reads `prowlarr.db` (SQLite) `Indexers` and `Applications` rows, Newznab only. It keeps indexer ids and API keys and then runs app-sync to rewrite `baseUrl`. This needs a SQLite reader (new dependency, needs sign-off) or a documented manual path.
8. **Search UX latency.** Slow indexers (10 to 20 s) block merged results.
   **Resolution:** a per-indexer timeout (default 15 s, configurable, as `queryTimeout`). The UI streams per-indexer results as they arrive (SSE) and shows per-indexer status chips. The JSON `/api/v1/search` waits for all results or timeouts, which is Prowlarr parity.
9. **Indexer error semantics.** Spec errors arrive as HTTP 200 plus XML. Some indexers send 429, 503 or Cloudflare HTML.
   **Resolution:** one upstream-response classifier (auth, limit, unavailable, malformed, ok) shared by search and grab. It drives backoff (5, 15, 30, 60, 180 min) and permanent disable on auth errors, with a health message.

---

## Dependencies this area would need (candidates, each needs sign-off)

- **HTTP client for indexers:** `reqwest` (rustls feature; the most widely used Rust client) or `hyper-util` client (lower level, already the base of reqwest). `quick-xml` (already a dep) handles caps and RSS parsing and writing.
- **HTTP server:** owned by the server-architecture worker. Every route here is plain GET/POST with query strings, XML or JSON bodies and redirects.
- **SQLite for history, releases and stats:** owned by the persistence worker. The Prowlarr importer reads SQLite too.
- **No AngleSharp-equivalent HTML scraper** is needed if scrapers stay out of scope.

## Open questions for the operator

1. **Torrents out of scope, no pass-through?** Recommended default: yes, usenet (Newznab) only. Users keep Prowlarr for torrents.
2. **Per-indexer endpoints plus app-sync push as the default wiring, aggregate as an extra?** Recommended default: yes. Per-indexer preserves the apps' per-indexer status and priority and is what Prowlarr users have.
3. **What should `system/status.appName` report?** Recommended default: `"fusenet"` with a Prowlarr-compatible `version` such as `"2.0.0"` only if a client is found to gate on it. No client read in this research checks `appName`; Homarr reads only `version`.
4. **Proxy NZB bytes (default) or redirect like Prowlarr?** Recommended default: proxy, with redirect as a per-indexer option.
5. **Build a Prowlarr backup importer in v1?** Recommended default: yes, Newznab indexers and Applications only. It is the smoothest migration and keeps existing Sonarr entries valid.
6. **Non-Newznab public indexers (NZBIndex JSON, BinSearch scraping)?** Recommended default: NZBIndex in a later release, scrapers never.
7. **ID-to-title conversion (Hydra-style, needs a TMDB key or TVmaze lookups)?** Recommended default: no for v1. Sonarr and Radarr already fall back to title searches.
8. **Notifiarr backup-corruption checks hit `/api/v1/system/backup`.** Recommended default: do not emulate them; return 404 so Notifiarr reports that backups are unsupported.
