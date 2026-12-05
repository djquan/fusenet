# SABnzbd API compatibility: research

Goal: give fusenet's web server a `/api?mode=...` surface that Sonarr, Radarr, Lidarr, Readarr, Prowlarr, NZBHydra2, Home Assistant, dashboards, mobile apps and exporters accept unchanged. This file gives four things:

- the wire contract as SABnzbd 4.5.4 implements it;
- what each client actually calls and validates;
- the traps;
- a ranked list of the hard problems, with a recommended resolution for each.

## Sources and how each claim was established

- **Live capture (measured).** SABnzbd 4.5.4 (`/usr/bin/sabnzbdplus`) ran as a plain process on 127.0.0.1:18090 with a throwaway config. A real NNTP backend (fusenet's own `fusenet-testserver` `serve` example) let jobs genuinely complete and fail, and a local HTTP server fed `addurl`.
  - 150 request/response pairs are in `fixtures/sabnzbd-api/` (copied into the repository; see its README). Each pair is three files: `<name>.request.txt` (the curl line), `<name>.response.txt` (status line and headers, minus Date and Server) and `<name>.body`.
  - `capture.sh` in the same folder is the capture tool.
  - Everything was shut down and `/tmp` was cleaned afterwards.
- **Source reading (read).** The SABnzbd 4.5.4 source installed at `/usr/share/sabnzbdplus/sabnzbd/` (`api.py`, `interface.py`, `constants.py`, `misc.py`, `cfg.py`, `nzbqueue.py`) was read for behaviour only. It is GPL-2.0+, so no code or text was copied.
- **Client source (read, by two sub-agents, then spot-checked).**
  - The *arr apps are GPL-3.0 and were read on `develop` under `src/NzbDrone.Core/Download/Clients/Sabnzbd/`. I re-read Sonarr's `SabnzbdProxy.cs` error path myself.
  - The other clients were read on their default branches. Links are given per client below.
- **Official doc.** SABnzbd API reference: https://sabnzbd.org/wiki/configuration/4.5/api. I did not use it as ground truth. Where it and the 4.5.4 behaviour could differ, the capture wins.

Labels: **measured** (seen in a capture), **read** (from source), **inferred** (reasoned, not run).

---

## 1. The SABnzbd 4.5.x API surface

### 1.1 Transport

| Topic | 4.5.4 behaviour | Label |
|---|---|---|
| URL | `<scheme>://host:port<url_base>/api`. Both `/api` and `/api/` work (`version_trailing_slash`). `url_base` defaults to `""` in 4.5 (`cfg.py:524`). `/sabnzbd/api` gives 404 unless `url_base=/sabnzbd` (`version_sabnzbd_prefix`). Many existing installs and Docker images do set `/sabnzbd`, and Dashy defaults its prefix to `/sabnzbd`. | measured, read |
| Methods | GET and POST both work. Parameters are merged from the query string, a urlencoded form body and multipart fields. Mylar sends everything in the form body (`addurl_formbody`). Prowlarr and NZBHydra2 POST with everything in the query and an empty body (`addurl_query_emptybody`). A POST without `Content-Length` gets CherryPy's `411`. Real clients always send the header. | measured |
| Repeated params | For `mode`, `name`, `value`, `value2`, `value3`, `start`, `limit` and `search`, only the first value counts (`api.py` `api_handler`). | read |
| Output | JSON is the default. Leaving out `output` returns JSON in 4.5 (`version_text`, `queue_no_output_param`). `output=xml` returns XML (section 1.6). There is no plain-text output mode any more. | measured |
| Content-Type | `application/json;charset=UTF-8` for every JSON reply, including errors. `text/xml;charset=utf-8` for XML. Auth failures are `text/html;charset=utf-8` (see below). Other headers: `Pragma: no-cache`, `Access-Control-Allow-Origin: *`, `X-Frame-Options: SameOrigin`. | measured |
| JSON envelope | There are three shapes (`report()`, `api.py:1120`). (a) An error is `{"status":false,"error":"<text>"}` with HTTP 200. (b) Success with no data is `{"status":true}`. (c) Data is `{"<keyword>": data}`, or the bare dict for add, delete and pause results (`{"status":true,"nzo_ids":[...]}`). | measured |
| Error texts | `expects one parameter`, `expects two parameters`, `expects integer value`, `item does not exist`, `not implemented` (also for unknown modes and a missing mode), `no file given`, `file does not exist`, `Format not supported`, `Config item does not exist`, `Configuration locked` (`api.py:90-101`). | read, measured |

### 1.2 Authentication

`interface.py` `secured_expose` and `check_apikey` (read), plus the `auth_*`, `err_*` and `old_key_after_rotation` captures (measured).

- **Two keys.** `api_key` (full) and `nzb_key` (add-only), both 32 hex characters, sent as `apikey=<key>`.
  - Each mode has an access level: **1** = add, accepts either key; **2** = normal API, needs the full key; **3** = config, shutdown and logs, needs the full key. Level 1 is `addfile`, `addurl`, `addlocalfile`, `version` and `auth`.
  - The same levels gate external access through `inet_exposure`. This is SABnzbd's "external internet access" setting (0..5); a call from a non-local IP is allowed only if its level is at or below that number.
- **`mode=version` and `mode=auth` skip the key check entirely.**
  - `auth` takes `key=` and returns `{"auth":"apikey"|"nzbkey"|"badkey"}`. With no key it returns `apikey`.
- **A bad or missing key is not a JSON error.**
  - It returns **HTTP 403** with `Content-Type: text/html;charset=utf-8` and a plain body: `API Key Incorrect` or `API Key Required`.
  - The body is empty if `api_warnings` is off.
  - This holds even with `output=json` or `output=xml`.
  - Using the NZB key on a level-2 mode gives `API Key Incorrect` (`err_nzbkey_on_queue`).
- **Hostname check.** A `Host:` header that is not an IP, `localhost`, `*.local` or listed in `host_whitelist` gets a 403 with the body `Access denied - Hostname verification failed: https://sabnzbd.org/hostname-check` (`err_hostname_check`, measured). This is the classic Docker trap, where clients call `http://sabnzbd:8080`.
- **External access.** A non-LAN client below the needed `inet_exposure` level gets a 403 with `External internet access denied - https://sabnzbd.org/access-denied` (read).
- **`ma_username` and `ma_password`** do not appear anywhere in 4.5's API path. They are pre-3.0 leftovers. Headphones, Medusa, SickChill and LazyLibrarian still send them, and they are ignored (read).
- **Web login.** Username and password protect only the web UI. API calls carrying a key bypass the login entirely (`check_for_login and not check_api_key`). There are no sessions or cookies on `/api` (read).
- **`config&name=set_apikey` rotates the key immediately** and returns `{"apikey":"<new>"}` (`config_set_apikey_rotates`). The old key then gets a 403 (`old_key_after_rotation`).

### 1.3 Mode table (4.5.4 `_api_table`, `api.py:1011-1102`)

The level is the key needed. Captured fixture names are in the last column.

| mode | name / sub-action | params | reply | lvl | fixtures |
|---|---|---|---|---|---|
| `version` | | | `{"version":"4.5.4"}` | 1, no key | `version_*` |
| `auth` | | `key` | `{"auth":"apikey"\|"nzbkey"\|"badkey"}` | 1, no key | `auth_*` |
| `addfile` | | multipart file in field **`name` or `nzbfile` only** (`api.py:304-322`); `cat`, `priority`, `pp`, `script`, `nzbname`, `password` | `{"status":bool,"nzo_ids":[...]}` | 1 | `addfile_*` |
| `addurl` | | `name`=URL, `nzbname`, `cat`, `priority`, `pp`, `script`, `password` | same; the id is returned before the fetch | 1 | `addurl_*` |
| `addlocalfile` | | `name`=server-side path, plus the same as above | same | 1 | `addlocalfile` |
| `queue` | (none) | `start`, `limit`, `search`, `cat` or `category`, `priority`, `status`, `nzo_ids` (comma lists) | `{"queue":{...}}` (1.4) | 2 | `queue_*` |
| `queue` | `delete` | `value`=ids comma list or `all`, `del_files`, `search` | `{"status":bool,"nzo_ids":[removed]}`; unknown id gives `{"status":false,"nzo_ids":[]}` | 2 | `queue_delete_*` |
| `queue` | `delete_nzf` | `value`=nzo, `value2`=nzf ids | `{"status","nzf_ids"}` | 2 | |
| `queue` | `rename` | `value`=nzo, `value2`=new name, `value3`=password | `{"status":bool}` | 2 | `queue_rename` |
| `queue` | `pause` / `resume` | `value`=ids comma list | `{"status":true,"nzo_ids":[...]}`, **echoed even for unknown ids** (`queue_resume_bad_id`) | 2 | |
| `queue` | `priority` | `value`=ids, `value2`=int | `{"position":n}`; -1 means unknown id; a non-int gives `expects integer value` | 2 | `queue_priority_*` |
| `queue` | `sort` | `sort`=`avg_age\|name\|size\|remaining`, `dir`=`asc\|desc` | `{"status":true}` | 2 | `queue_sort_name` |
| `queue` | `change_complete_action` | `value` | `{"status":true}` | 2 | |
| `queue` | `purge` | `search` | like delete; an empty queue gives `{"status":false,"nzo_ids":[]}` | 2 | `queue_purge` |
| `history` | (none) | `start`, `limit` (0 means `history_limit` config), `search`, `cat` or `category`, `status`, `failed_only`, `nzo_ids`, `archive=1`, `last_history_update` | `{"history":{...}}`, or `{"history":false}` when `last_history_update` equals the current counter | 2 | `history_*` |
| `history` | `delete` | `value`=ids, or `all\|failed\|completed`; `del_files`; `search`; `archive` (**defaults to archiving**; only `archive=0` deletes for good) | `{"status":true}`, **even for unknown ids** | 2 | `history_delete_*` |
| `history` | `mark_as_completed` | `value`=ids | `{"status":true}` | 2 | |
| `retry` | | `value`=nzo, optional `nzbfile` upload, `password` | `{"status":true,"nzo_id":"<NEW id>"}`, or `item does not exist` | 2 | `retry_*` |
| `retry_all` | | | `{"status":true}` | 2 | |
| `cancel_pp` | | `value`=ids | `{"status","nzo_ids"}` | 2 | |
| `switch` | | `value`=nzo, `value2`=nzo or index | `{"result":{"position":n,"priority":p}}` | 2 | `switch_*` |
| `change_cat` | | `value`=nzo, `value2`=cat | `{"status":true}` | 2 | |
| `change_script` | | `value`, `value2` | `{"status":true}` | 2 | |
| `change_opts` | | `value`, `value2`=pp 0..3 | `{"status":true}` | 2 | |
| `get_files` | | `value`=nzo | `{"files":[{filename,mbleft,mb,bytes,age,nzf_id,status}]}`; unknown id gives `{"files":[]}` | 2 | `get_files*` |
| `move_nzf_bulk` | | `value`, `name`=top/up/down/bottom, `nzf_ids`, `size` | | 2 | |
| `pause` / `resume` | | | `{"status":true}` | 2 | `pause_*`, `resume_*` |
| `pause_pp` / `resume_pp` | | | `{"status":true}` | 2 | |
| `config` | `speedlimit` | `value`: percent (`50`), or absolute (`2M`, `500K`); `0` or empty means none | `{"status":true}` | 2 | `config_speedlimit_*` |
| `config` | `set_pause` | `value`=minutes | `{"status":true}` | 2 | |
| `config` | `set_apikey` / `set_nzbkey` / `regenerate_certs` / `test_server` / `create_backup` / `purge_log_files` | | | 3 | |
| `get_config` | | `section`, `keyword` (filters) | `{"config":{...}}` (1.5) | 3 | `get_config*` |
| `set_config` | | `section`, `keyword` or `name`, then field=value | `{"config":{section:{...}}}`; unknown key gives `Config item does not exist` | 3 | `set_config_*` |
| `set_config_default` / `del_config` | | `keyword` / `section`+`keyword` | `{"status":true}` | 3 | |
| `get_cats` | | | `{"categories":["*","tv",...]}` | 2 | `get_cats*` |
| `get_scripts` | | | `{"scripts":[...]}` | 2 | |
| `fullstatus` | | `skip_dashboard`, `calculate_performance` | `{"status":{...}}` (1.4) | 2 | `fullstatus*` |
| `status` | `unblock_server`, `delete_orphan`, `delete_all_orphan`, `add_orphan`, `add_all_orphan`; with no name it acts as `fullstatus` | `value` | | 2 | `status_alias` |
| `server_stats` | | | `{"total","month","week","day":int,"servers":{name:{total,month,week,day,daily:{date:int},articles_tried:{date:int},articles_success:{date:int}}}}` | 2 | `server_stats` |
| `warnings` | `name=clear` | | `{"warnings":[{type,text,time,origin}]}` | 2 | `warnings` |
| `translate` | | `value` | `{"value":"<translated>"}` | 2 | `translate_ping` |
| `showlog` | | | the log file as an attachment | 3 | `showlog_head` |
| `browse` | | `name`=dir, `compact`, `show_files`, `show_hidden_folders` | `{"paths":[...]}` | 3 | `browse` |
| `rss_now`, `watched_now`, `reset_quota`, `disconnect` | | | `{"status":true}` | 2/3 | |
| `eval_sort` | | `sort_string`, `job_name`, `multipart_label` | `not implemented` without valid input | 3 | |
| `shutdown`, `restart`, `restart_repair` | | | `{"status":true}`, sent as the process exits (the body was cut off in `shutdown`) | 3 | `shutdown` |
| `gc_stats` | | | `{"value":[...]}` | 3 | |
| `test_email`, `test_notif`, `test_osd`, `test_prowl`, `test_pushover`, `test_pushbullet`, `test_apprise`, `test_nscript`, `test_windows` | | | | 3 | |
| `qstatus`, unknown, missing | | | `{"status":false,"error":"not implemented"}` (200) | | `qstatus`, `err_unknown_mode` |

`qstatus` was removed before 4.x. Nothing current should call it.

### 1.4 Queue, history and status shapes (measured: `queue_with_jobs`, `history_after_run`, `fullstatus_skip_dashboard`)

**Queue header**
- **Strings:** `version`, `pause_int` (`"0"` or `"M:SS"`), `diskspace1`/`diskspace2` and `diskspacetotal1`/`diskspacetotal2` (GB, `"44.49"`), `diskspace1_norm`/`diskspace2_norm` (`"44.5 G"`), `speedlimit` (percent, `"100"` = none), `speedlimit_abs` (bytes/s, `"0"` = none), `have_warnings` (count), `quota`/`left_quota` (`"0 B"`), `cache_art`, `cache_size`, `kbpersec` (`"0.00"`), `speed` (`"0"` or `"1.2 M"`), `mbleft`/`mb` (`"0.29"`; only jobs that are not paused count toward these), `sizeleft`/`size` (`"300 KB"`), `status` (`Idle\|Paused\|Downloading`), `timeleft` (`"0:00:00"`).
- **Bools:** `paused`, `paused_all`, `have_quota`.
- **Ints:** `noofslots_total`, `noofslots`, `start`, `limit`, `finish`.
- **Other:** `finishaction` is null or a string; `slots` is a list.

**Queue slot**
- **Ints:** `index`, `time_added` (epoch).
- **Strings:** `nzo_id`, `unpackopts` (`"0".."3"`), `priority` (`"Force"\|"Repair"\|"High"\|"Normal"\|"Low"`; see trap T3), `script` (`"Default"`, `"None"` or a name), `filename`, `password` (`""` when none), `cat` (the string `"None"` when unset), `mbleft`, `mb`, `size`, `sizeleft`, `percentage` (an integer string), `mbmissing`, `status`, `timeleft`, `avg_age` (`"1116d"`, `"5h"`, `"12m"` or `"-"`).
- **Other:** `labels` is a list of strings (`"ALTERNATIVE"`, `"DUPLICATE"`, `"WAIT 56 sec"`, `"PROPAGATING x min"` and so on); `direct_unpack` is null or a string.
- There is **no `eta` field in 4.5**. Notifiarr declares one; it is simply absent.

**History header**
- `total_size`, `month_size`, `week_size`, `day_size` are strings with **no `B` suffix**: `"608 K"`, and `"0"` when empty.
- `slots` is a list; `ppslots` and `noofslots` are ints.
- `last_history_update` is an int; it is a change counter, not a timestamp.
- `version` is a string.

**History slot**
- **Ints:** `completed` (epoch), `download_time`, `postproc_time` (seconds), `downloaded`, `bytes`, `time_added`.
- **Strings:** `name`, `nzb_name`, `category` (`"*"` for Default), `pp` (a letter: `""`, `"R"`, `"U"` or `"D"`), `script`, `report`, `status`, `nzo_id`, `storage` (absolute final path), `path` (incomplete path), `script_line`, `fail_message`, `url_info`, `md5sum`, `size` (`"300 KB"`), `action_line`.
- **Null or string:** `url`, `completeness`, `meta`, `series`, `password`, `duplicate_key` (`"show/1/1"`).
- **Bools:** `archive`, `loaded`, `retry` (true when retry is possible).
- **`stage_log`** is a list of `{name, actions:[str]}`. Stage names include `Source`, `Download`, `Servers`, `Repair`, `Unpack` and `Script`.
- A failed job's `storage` points at the **incomplete** folder, and that folder keeps the job's original name (`Form.Body.Add`) even after a rename to `Renamed.Job`.

**`fullstatus`**
- The queue-header fields above, plus `uptime`, `color_scheme`, `confighelpuri`, `pid`, `active_lang`, `rtl`, `my_lcldata`, `my_home`, `webdir`, `url_base`, `windows`, `macos`, `power_options`, `pp_pause_event`, **`apikey`**, `new_release`, `new_rel_url`, `logfile`, `weblogfile`, `loglevel`, `folders`, `configfn`, `warnings` (list), `delayed_assembler`, `loadavg`, `pystone`, `downloaddir`, `downloaddirspeed`, **`completedir`**, `completedirspeed`, `internetbandwidth`.
- `servers[]`: `servername`, `serveractive`, `serveractiveconn`, `servertotalconn`, `serverconnections`, `serverssl`, `serversslinfo`, `serveripaddress`, `servercanonname`, `serverwarning`, `servererror`, `serverpriority`, `serveroptional`, `serverbps`.
- `skip_dashboard=1` drops the slow local-IP and DNS probes.

**Formats**
- `timeleft` is `H:MM:SS`, or `D:HH:MM:SS` once it passes 24 h (`misc.format_time_left`).
- Unit strings divide by 1024 with the suffixes ` K`, ` M`, ` G`, ` T`, ` P`, written with one decimal from M upward. The queue and slot `size` fields append `B` (`"300 KB"`); the history `*_size` fields do not (`"608 K"`).

**Status enum** (`constants.py:153-170`)
- Queue side: `Idle`, `Checking`, `Downloading`, `Fetching`, `Grabbing`, `Paused`, `Queued`, `Propagating`, `Deleted`.
- Post-processing and history side: `Completed`, `Extracting`, `Failed`, `Moving`, `QuickCheck`, `Repairing`, `Running`, `Verifying`.
- Jobs being post-processed appear at the top of `history` with those statuses and are counted in `ppslots`.

**Priority values:** -100 means Default (inherit from the category), then -4 Stop, -3 Duplicate, -2 Paused, -1 Low, 0 Normal, 1 High, 2 Force, 3 Repair (internal). Adding with -2 gives a Paused job whose slot `priority` reads `"Normal"` (`queue_with_jobs`).

**pp values:** 0 none, 1 repair, 2 repair+unpack, 3 repair+unpack+delete. In history they appear as the letters `R`, `U` and `D`.

### 1.5 Categories and `get_config`

- **Fields per category:** `name`, `order` (int), `pp` (string; `""` means inherit), `script` (`"Default"` means inherit), `dir` (a relative or absolute path; `""` means no subfolder; a trailing `*` means "no job folder"), `newzbin` (legacy alias list, `""`), and `priority` (int; -100 means inherit) (`get_config_categories`).
- **The `*` category** is the Default and is always present first. Its pp, script and priority are the fallbacks.
- **Unknown or invalid categories.** `cat=nosuchcat` on add is silently mapped to `*` (`addfile_badcat` comes back with `cat:"*"`).
- **Category from the NZB.** A `<meta type="category">` in the NZB, or indexer categories, can be mapped through `newzbin` aliases (read).
- **Where completed jobs go.** The final path is `complete_dir/<cat.dir>/<job name>` (`history_after_run`: `.../complete/tv/From.Url` for `tv`, and `.../complete/Show.S01E01.720p` for `*`).
- **`get_config` with no section** returns these sections: `misc` (158 keys), `logging`, `ncenter`, `acenter`, `ntfosd`, `prowl`, `pushover`, `pushbullet`, `apprise`, `nscript`, `categories`, `servers`.
  - **`sorters` appears only when sorters exist.**
  - The 4.x `misc` has **no `enable_tv_sorting`, `tv_categories` or similar keys** any more; the *arr apps treat them as absent or false.
  - Server passwords are returned (masked when set; empty here).
  - `section=misc&keyword=api_key` returns `{"config":{"misc":{"api_key":"..."}}}` (Mylar relies on this).

### 1.6 XML output

- **Root element.** It is the reply keyword (`<queue>`, `<history>`, `<categories>`, `<version>`), or `<result>` for status, error and add replies.
- **Lists.** Items are `<item>` (two levels deep) or `<slot>` (three levels deep).
- **Booleans** are `True` and `False`.
- Fixtures: `version_xml`, `queue_empty_xml`, `queue_xml_withjobs`, `history_xml`, `get_cats_xml`, `fullstatus_xml`, `addfile_xml`, `error_xml`.
- **No client found in this research uses XML.**

### 1.7 nzo_id, names, passwords, duplicates

- **nzo_id format.** `SABnzbd_nzo_` plus 8 characters from `[a-z0-9_]`. An underscore can appear inside, as in `SABnzbd_nzo_zsodgk_h` and `SABnzbd_nzo__kfizp0n`.
  - The id is stable from the queue into history (measured).
  - **`retry` issues a new id** and replaces the old history row (`retry_failed` returned `SABnzbd_nzo_rn21g022` for `g6i9e6rz`, and the old id disappeared).
- **Job name.** It is `nzbname` if given, else the upload filename minus `.nzb`. Duplicate names are allowed in the queue.
- **`addurl` placeholder.** Before the NZB arrives, the slot is `filename: "Trying to fetch NZB from <url>"`, `status: "Grabbing"`, `cat: "None"`, `priority: 0` (an **int**), and `labels: ["WAIT 56 sec"]` while retrying. A URL that cannot be reached keeps retrying; it does not fail immediately (`addurl_unreachable`, `queue_with_jobs` slot 10).
- **Password.** It comes from the `password` param, or from the name: `Name {{pw}}.nzb` gives job `Name` with password `pw`; `Name password=pw.nzb` also works.
  - If `password` is also given, the braces stay in the name (`queue_password_jobs`).
  - The password shows in plain text in the queue slot, and as null in history.
- **Duplicates** (`misc.no_dupes`: 0 off, 1 discard, 2 pause, 3 fail, 4 tag; plus `no_series_dupes` and `series_propercheck`):
  - **Against a queued job:** under 1, 2 and 3 alike, the new job is added paused with label `ALTERNATIVE` (`queue_dups`).
  - **Against a completed history job:**
    - **discard** gives `{"status":false,"nzo_ids":[]}` (`addfile_dup_of_history_discard`). Sonarr treats this as "rejected".
    - **fail** gives a valid id whose job goes straight to history as `Failed` with `fail_message: "Duplicate NZB"` (`history_dups_after`).
- **Garbage upload.** A file that does not parse gives `{"status":false,"nzo_ids":[]}` (`addfile_garbage`). A missing file gives `expects one parameter`.

---

## 2. What each client calls

### 2.1 Endpoint x client matrix

Legend:
- **T** = test or connection check.
- **P** = polled.
- **W** = write action.
- **A** = add.
- **c** = called only in a fallback branch.

| mode / action | Sonarr, Radarr, Lidarr, Readarr | Prowlarr | NZBHydra2 | HA | Homepage | Homarr | Organizr | Dashy, Heimdall | LunaSea | Notifiarr | exportarr, sabnzbd_exporter | Mylar3 | LazyLibrarian | Medusa, SickChill | Headphones |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `version` | T (+ every `HasVersion`) | T | | | | | | | (typed client) | | | T (no key) | | | |
| `auth` | | | | | | | | | | | | | T | T | |
| `get_config` | T x3 | T x3 | | | | | | | | | | T (`section=misc&keyword=api_key`) | | | W (`section=misc`) |
| `fullstatus` | c (`skip_dashboard=1`, relative `complete_dir` only) | c | | | | | | | T, P | | | | | | |
| `get_cats` | | | T | | | | | | P | | | | T | | |
| `addfile` | A | A | A | | | | | | A | | | | | A | A (`nzbfile`) |
| `addurl` | | A (redirect indexers) | A | | | | | | A | | | A (form body) | A | A | A |
| `queue` | P (`start=0&limit=0&category=`) | c | T, P | T, P (`limit=10`) | P | P (`limit=`) | T, P | T, P | P (`limit=100`) | P | P | P (`nzo_ids=`) | P (`limit=100`) | T, P | |
| `queue&name=delete` | W | | | | | W | | | W | | | | W | | |
| `queue&name=pause\|resume` | | | | | | W | W | | W | | | | | | |
| `queue&name=priority\|rename\|sort\|change_complete_action` | | | | | | | | | W | | | | | | |
| `history` | P (`start=0&limit=60&category=`) | | P (`archive=0`) | P (`limit=1`) | | P (+ `archive=1` paging) | P (`limit=100`) | | P (`limit=200`) | P (`archive=1`) | | P (`nzo_ids=` if version >= 3.2.0) | P | P | |
| `history&name=delete` | W (`archive=0` only for Failed) | | | | | W | | | W | | | W | W | | |
| `pause` / `resume` | | | | W | | W | W | | W | | | | | | |
| `config&name=speedlimit` | | | | W (percent) | | | | | W | | | | | | |
| `config&name=set_pause` | | | | | | | | | W | | | | | | |
| `translate&value=ping` | | | | | | T | | | | | | | | | |
| `server_stats` | | | | | | | | | P | | P | | | | |
| `retry`, `switch`, `change_cat` | | | | | | | | | W | | | | | | |

Notes:
- The *arr apps never call `retry`; the method in their proxy is dead code.
- Overseerr and Jellyseerr (now Seerr), Bazarr, Unpackerr and Tdarr do **not** talk to SABnzbd. They talk to Sonarr and Radarr (read).
- **nzb360** is closed source and nothing public documents its calls. It reads the queue and history, so it needs the full key (inferred). Treat it like LunaSea until it can be tested.
- Sources:
  - Sonarr: https://github.com/Sonarr/Sonarr/tree/develop/src/NzbDrone.Core/Download/Clients/Sabnzbd (`Sabnzbd.cs`, `SabnzbdProxy.cs`, `Responses/`, `SabnzbdCategory.cs`, `JsonConverters/SabnzbdQueueTimeConverter.cs`, `SabnzbdPriorityTypeConverter.cs`, `SabnzbdStringArrayConverter.cs`). Radarr, Lidarr, Readarr and Prowlarr have the same path in their own repos.
  - HA: https://github.com/home-assistant/core/tree/dev/homeassistant/components/sabnzbd, plus `pysabnzbd` 1.1.1 (https://github.com/jeradM/pysabnzbd).
  - Homepage: https://github.com/gethomepage/homepage/tree/main/src/widgets/sabnzbd
  - Homarr: https://github.com/homarr-labs/homarr/tree/dev/packages/integrations/src/download-client/sabnzbd
  - Organizr: https://github.com/causefx/Organizr/blob/v2-master/api/homepage/sabnzbd.php
  - NZBHydra2: https://github.com/theotherp/nzbhydra2 `core/src/main/java/org/nzbhydra/downloading/downloaders/sabnzbd/Sabnzbd.java`
  - LunaSea: https://github.com/JagandeepBrar/LunaSea `lib/modules/sabnzbd/core/api/api.dart` and `lib/api/sabnzbd/`
  - Notifiarr: https://github.com/Notifiarr/notifiarr `pkg/apps/apppkg/sabnzbd/sabnzbd.go`
  - exportarr: https://github.com/onedr0p/exportarr `internal/sabnzbd/`
  - sabnzbd_exporter: https://github.com/msroest/sabnzbd_exporter
  - Mylar3: https://github.com/mylar3/mylar3 `mylar/sabnzbd.py`
  - LazyLibrarian: https://github.com/lazylibrarian/LazyLibrarian `lazylibrarian/sabnzbd.py`
  - Medusa: https://github.com/pymedusa/Medusa `medusa/clients/nzb/sab.py`
  - SickChill: https://github.com/SickChill/SickChill `sickchill/oldbeard/sab.py`
  - Headphones: https://github.com/rembo10/headphones `headphones/sab.py`
  - Dashy: https://github.com/Lissy93/dashy `src/components/Widgets/Sabnzbd.vue`
  - Heimdall: https://github.com/linuxserver/Heimdall-Apps `SABnzbd/SABnzbd.php`

### 2.2 Sonarr, Radarr, Lidarr, Readarr (the contract that matters most)

**Request shape**
- The URL is `http[s]://host:port[/urlBase]/api?mode=...&<params>&apikey=<key>&output=json`. If the key is blank, they send `ma_username` and `ma_password` instead.
- Header: `Accept: application/json`.
- `addfile` is a POST; everything else is a GET.

**Add**
- They download the NZB themselves and only ever use `addfile`.
- The multipart part is named `name`, with `filename="<clean title>.nzb"` and `Content-Type: application/x-nzb`.
- `cat` and `priority` go in the query string. `priority` is -100 by default; Recent and Older priorities are separate settings.
- They never send `pp`, `script` or `nzbname`.
- They need `nzo_ids[0]`. An empty list throws "rejected".

**Test, in order**
1. **`version`.**
   - The version is matched with an unanchored regex `\d+\.\d+\.(\d+|x)`. The string `develop` maps to 3.0.0, with only a warning.
   - **The minimum is effectively 0.7.0** (the check is `Major >= 1 || Minor >= 7`).
   - A non-JSON body or an unparseable version gives "Unknown Version".
2. **`get_config`.** An exception whose message contains `API Key Incorrect` or `API Key Required` becomes an API-key field error.
3. **`pre_check`.** It is checked only for versions below 1.1.
4. **Category checks.**
   - The arr's category must exist in `categories[].name`, matched exactly. A blank arr category is treated as `*`/Default.
   - Its `dir` must not end in `*`.
   - No active `sorters[]` entry may list the category (Sonarr and Radarr only).
   - `enable_tv_sorting`, `enable_movie_sorting` and `enable_date_sorting` must be false, or their lists must exclude the category.
   - If `misc.complete_dir` is not an absolute path, they call `fullstatus&skip_dashboard=1` and read `status.completedir`.
   - **`categories[].dir` must never be null**; a null makes `.TrimEnd` crash.

**Auth error path (my own read of `SabnzbdProxy.cs`, `ExecuteRequest` and `CheckForError`)**
- The real 4.5.4 403 surfaces as an `HttpException`. That becomes "Unable to connect to SABnzbd, HTTP request failed: [403:Forbidden] ...", **not** the API-key field error.
- The key-text match only fires for a 200 body that is JSON `{"status":false,"error":"API Key Incorrect"}`, or plain text starting with `error`, which older SABnzbd versions sent.
- So a 403 is what users see with real SABnzbd today. A 200 JSON error would give a better message in the arrs, but would break HA, Homarr and Medusa expectations (see H6).

**Remove-completed detection**
- They read `history_retention_option`: `all` means "keeps history". `number-*` and `all-*` mean "removes". `days-*` means removes if the number is below 14.
- They fall back to the legacy `history_retention`.
- Send `"all"` to avoid a health warning.

**Poll**
- Calls: `queue?start=0&limit=0&category=<cat>` and `history?start=0&limit=60&category=<cat>`.
- They **also filter client-side by exact, case-sensitive category**: queue slot `cat`, history slot `category`. They also accept `*` when their own category is blank.
- **Queue fields read** (Json.NET; numeric strings coerce): `queue.paused` (bool); slot `nzo_id`, `filename`, `cat`, `mb`, `mbleft`, `timeleft`, `status`, `priority`, `percentage` (declared but unused), `index`.
- **`timeleft` must split on `:` into 3 or 4 int parts.** Anything else, including null, `""` or fractional seconds, throws, and **the whole poll fails**.
- **`status` must be one of 16 enum names** (Grabbing, Queued, Paused, Checking, Downloading, QuickCheck, Verifying, Repairing, Fetching, Extracting, Moving, Running, Completed, Failed, Deleted, Propagating). **An unknown string throws and fails the whole poll.**
  - `Idle` is not in their enum. That is fine, because the queue header `status` is never read.
- **`priority`** goes through `Enum.TryParse`. Unknown values become Normal, but a JSON null throws.
- **Queue mapping:**
  - `(queue.paused && priority != Force) || status == Paused` gives Paused.
  - `Queued`, `Grabbing` and `Propagating` give Queued.
  - Everything else gives Downloading.
  - A title prefix `ENCRYPTED / ` marks the job encrypted.
- **History fields read:** `nzo_id`, `name`, `category`, `bytes` (long), `status`, `storage`, `fail_message`, `download_time`, `nzb_name`.
- **History mapping:**
  - `Failed` gives Failed. The exception is a fail message equal to "Unpacking failed, write error or disk is full?", which gives Warning.
  - `Completed` gives Completed. Anything else gives Downloading.
- **Import path.**
  - `OutputPath` is `remotePathMap(storage)`, keyed on the configured host.
  - Then **any ancestor folder whose name equals the slot `name` becomes the output path**. So the job folder must be named exactly as the history `name`.

**Remove**
- They first look the id up in the queue; if it is there, they call `queue&name=delete&del_files=0|1&value=<id>`.
- Otherwise they call `history&name=delete&del_files=0|1&value=<id>&archive=<0 if Failed else 1>`.
- One id per call.
- With "delete data" on a Completed job, the arr deletes the folder itself first.

**App differences**
- Radarr, Lidarr and Readarr parse `queue` and `history` via `JObject.SelectToken` after a raw error check. A missing `queue` or `history` key crashes them.
- Lidarr and Readarr have no `sorters`.
- **Prowlarr** maps `develop` to 1.1.0, not 3.0.0. It uses `addurl` (`name=<indexer url>` in the query, empty POST body) when the indexer is set to redirect, and `addfile` otherwise. It checks that every mapped category exists. It never polls.

### 2.3 Other clients: what breaks them

| Client | Hard requirements |
|---|---|
| HA (`pysabnzbd`) | Every reply needs `Content-Type: application/json` (aiohttp `.json()`). The config flow is `mode=queue`. Sensors read `queue.version` (KeyError if missing), `status`, `kbpersec`, `mb`, `mbleft`, `diskspace1`, `diskspacetotal1`, `noofslots_total`, `speedlimit`, and `have_warnings` (compared with `"0"`). It reads history `*_size` strings by suffix letter. Writes: `pause`, `resume`, `config&name=speedlimit&value=<0..100>`. A top-level `status:false` raises. |
| Homepage | Calls `/api/?apikey=..&output=json&mode=queue`, **with a trailing slash**. The body must have a top-level `queue`. Reads `speed` (`"<num> <unit>"`), `noofslots` (number) and `timeleft`. Optional basic auth. |
| Homarr v1 | Its test is `mode=translate&value=ping`: any 2xx JSON passes, so a bad key must be non-2xx. Zod schema: `queue.paused` bool; `kbpersec` string; slot `index` **number**, `mb` and `percentage` **strings**; history slot `download_time`, `completed`, `postproc_time` and `bytes` **numbers**. |
| NZBHydra2 | Test is `mode=queue` with a JSON content type. Uses `get_cats`. `addurl` is a POST with params in the query. `addfile` uses part `name` with `application/xml`. Reads `queue.paused` (a null throws), and `percentage` with `Integer.parseInt`, so it must be an integer string. Its `timeleft` parser handles only `H:MM:SS` and `M:SS` and breaks on the 4-part day form; real SABnzbd has the same issue. History is read with `archive=0`, newest first. |
| Notifiarr | Go `,string` tags: queue `diskspace*`, `speedlimit`, `kbpersec`, `mb`, `mbleft`, `cache_max` must be **quoted**. Size strings like `"1.2 G"` must have a known unit. Slot `priority` is a string, so the real `addurl` placeholder's int `0` would break its decode (inferred from types). |
| exportarr | Queue fields must be strings or absent, except `paused`, `paused_all`, `have_quota` (bool) and `noofslots_total` (number). Calls `server_stats`, which needs `total` and `servers.<n>.total`. |
| LunaSea | Dart `as String` casts. Uses `fullstatus` (`uptime`, `version`, `speedlimit*`, `diskspace*` strings), `server_stats`, `get_cats`, queue `limit=100`, history `limit=200` with `stage_log`, `storage` and `fail_message`, and the full set of write actions. `switch` must return `{"result":{"position":n}}`. |
| Mylar3 | `addurl` params only in the **POST form body**. Test: `version` without a key, then `get_config&section=misc&keyword=api_key`. **Mylar stores the returned key**, upgrading an NZB key to the full one. Polls `queue&nzo_ids=<id>` and `history&nzo_ids=<id>` (version >= 3.2.0, PEP 440 parse). Reads `storage` (empty means still moving) and `stage_log`. |
| Headphones, SickChill, CouchPotato | `addfile` multipart part named **`nzbfile`**. Headphones reads `get_config&section=misc` `replace_spaces` and `replace_dots`. |
| LazyLibrarian | Test: `auth`, then `get_cats` (must include the configured category). `status` must be a real JSON bool (`is True`). |
| Medusa | Matches `API Key Required` and `API Key Incorrect` in a JSON `error` (`sab.py:133-149`). With a real 403 plain-text body that match cannot happen; it sees an HTTP error instead (inferred). |

---

## 3. Traps clients depend on that the docs do not spell out

- **T1. Numbers as strings.**
  - Queue: `kbpersec`, `mb`, `mbleft`, `diskspace*`, `speedlimit*`, `have_warnings`, `pause_int`, `cache_*`, `quota`, `left_quota`.
  - Slot: `mb`, `mbleft`, `mbmissing`, `percentage`, `unpackopts`.
  - History: `*_size`.
  - `get_files`: `bytes` is `"305286.00"`.
  - Real numbers are: `noofslots`, `noofslots_total`, `start`, `limit`, `finish`, `index`, `time_added`, and history `bytes`, `downloaded`, `completed`, `download_time`, `postproc_time`.
  - Strict decoders (Notifiarr, exportarr, LunaSea, Homarr) fail when a value has the wrong JSON type.
- **T2. `noofslots` vs `noofslots_total`.**
  - `noofslots_total` counts jobs that are **not paused** (or are Force).
  - `noofslots` is the full queue length, or the filtered count when `search` or `nzo_ids` is given.
  - `cat`, `status` and `priority` filters do **not** change `noofslots` (`queue_filter_*`, `nzbqueue.py:822-853`).
  - So 11 paused jobs read `noofslots: 11, noofslots_total: 2`.
- **T3. `priority` type is inconsistent.**
  - It is a name string (`"Force"`, `"High"`, `"Normal"`, `"Low"`, or `"Repair"`), except for priorities outside that map. A Grabbing placeholder at -100 yields the **int** `0`.
  - Emitting a string always is safer than copying the quirk.
- **T4. `cat` is the string `"None"` when unset.** It is not null.
- **T5. `timeleft`** is `"0:00:00"` whenever the job is paused, the queue is paused, or the job is not downloading. Force priority overrides this.
- **T6. Global pause.**
  - `queue.paused` is a bool.
  - While paused, slots keep their own status: Paused, or Queued for jobs not paused individually.
  - **Force-priority jobs show `Downloading` even while globally paused** (`queue_filter_status`).
- **T7. `pause` and `resume` echo unknown ids** with `status:true`. `queue&name=delete` does not: it returns `status:false`. `history&name=delete` returns `true` for unknown ids.
- **T8. History delete archives by default.**
  - `archive=1` (or omitting it) hides the row into the archive view (`history&archive=1`).
  - Only `archive=0` removes it for good.
  - Sonarr sends `archive=1` except for failed jobs.
- **T9. `last_history_update`** is a change counter. Echoing the current value gives `{"history":false}`, a **bool**.
- **T10. Retry changes the nzo_id.**
- **T11. `addurl` returns an id immediately.** The job then sits in the queue as `Grabbing` with a placeholder filename. Failure to fetch keeps retrying, with a `WAIT n sec` label.
- **T12. Multipart parts.**
  - Only `name` or `nzbfile` are read.
  - The filename comes from the part's `filename=`.
  - Compressed uploads (`.gz`, `.bz2`, `.zip`, `.rar`, `.7z`) are accepted (help text, `sabnzbdplus --help`).
- **T13. Unknown categories fall back to `*`.** They are not an error.
- **T14. Errors are HTTP 200 JSON, except auth, access and hostname failures**, which are 403 plain text.
- **T15. `speedlimit` semantics.**
  - `speedlimit` is a **percent** string (`"100"` = none).
  - `speedlimit_abs` is bytes/s (`""` or `"0"` = none).
  - `config&name=speedlimit&value=` takes a percent, or an absolute value with a `K` or `M` suffix.
- **T16. `fullstatus` exposes the full `apikey`.** Mylar's `get_config` key fetch does the same. Both are level 2 or 3 and need the full key.
- **T17. The `version` reply must be a numeric dotted string.** CouchPotato calls `split('.')` and does `int()` on the parts, and Mylar uses PEP 440. `develop` is accepted by the arrs but breaks those two.

---

## 4. NZBGet JSON-RPC: is it worth supporting too?

- **The API (read, from general knowledge of the protocol, not re-verified this session).**
  - It is JSON-RPC (also XML-RPC and JSONP) at `http://user:pass@host:6789/jsonrpc`, with HTTP basic auth or credentials in the path.
  - Methods include `version`, `status`, `listgroups`, `history`, `append` (base64 NZB content or a URL, plus category, priority, add-paused, dupe key, mode and post-processing parameters), `editqueue` (a command plus id lists: GroupPause, GroupResume, GroupDelete, GroupFinalDelete, HistoryDelete, HistoryRedownload and so on), `config`, `loadconfig`, `rate` and `pausedownload`.
  - The job model is different: integer `NZBID`, `Status` strings like `DOWNLOADING`, `PP_QUEUED`, `SUCCESS/UNPACK`, `FAILURE/PAR`, and sizes split into `FileSizeLo` and `FileSizeHi`.
- **Clients that support NZBGet.** Sonarr, Radarr, Lidarr, Readarr, Prowlarr, NZBHydra2, LunaSea, nzb360, Homepage, Homarr and Notifiarr all support NZBGet as well as SABnzbd (inferred from their client lists; not individually re-read).
- **No client in this survey supports only NZBGet.** Every important client supports SABnzbd.
- **Recommendation: no NZBGet API in the MVP.** It doubles the conformance surface: a second status model, integer ids and a second auth scheme. In return it unlocks no client that the SABnzbd API does not already cover. Revisit only if a real user names a client that supports NZBGet alone.

---

## 5. Hard problems, ranked, with a recommended resolution

**H1. Status mapping from fusenet's job lifecycle to SABnzbd's two-list model.** This is the highest risk, because one unknown value breaks every *arr poll.

- SABnzbd splits a job across `queue` (pre-download and download) and `history` (post-processing and finished). Post-processing jobs appear at the top of history with `Verifying`, `Repairing`, `Extracting`, `Moving` or `Running`, and are counted in `ppslots`.
- The *arr apps throw on any status string outside the 16 names.
- Resolution:
  - Make the job state in the web layer a closed Rust enum.
  - Give it one total function to `(list: Queue|History, status: SabStatus)`, where `SabStatus` is an enum whose `Serialize` emits exactly SABnzbd's strings.
  - Golden tests over every engine state.
  - fusenet's pipeline stages (verify, repair, rename, unpack) map onto `Verifying`, `Repairing`, `Extracting` and `Moving`.

**H2. JSON type fidelity across strict decoders.**

- Each field must be the right JSON type (string vs number vs bool, string `"None"` vs null), in the right number format (`"%.2f"`, unit strings, `H:MM:SS`). Json.NET, Go `,string` tags, Dart casts, zod and Java `parseInt` all decode differently, and no single client tolerates everything.
- Resolution:
  - Use dedicated response structs, separate from the domain types. Numeric-looking fields are typed as `String`, built by small formatters (`mb2`, `units`, `units_b`, `timeleft`, `percent`).
  - Then run shape tests: replay the fixtures and compare **key sets and JSON types**, not values, against the captured 4.5.4 bodies.
  - Where 4.5.4 is itself inconsistent (the int priority in T3), emit the consistent string.

**H3. The path contract for import.**

- The arrs (and Mylar) import from `history.slots[].storage`. They need it to be an absolute path that they can reach (through remote path mapping in Docker), whose job folder is named exactly the history `name`, under `complete_dir/<category dir>/`.
- Name collisions, renames and the job-folder `*` rule all interact with this.
- Resolution:
  - Fix the layout: `complete_dir/<cat.dir or "">/<sanitised job name>[.N on collision]`. History `name` is the final folder name (after `.N`).
  - Always report `misc.complete_dir` as absolute, so the arrs skip the `fullstatus` fallback (still implement `fullstatus.completedir`).
  - Never emit a `dir` ending in `*`.
  - Failed jobs report `storage` as the incomplete path, as SABnzbd does.

**H4. Durable nzo_ids and the job store.**

- Ids must survive restarts and move from the queue into history unchanged. The arrs store them for weeks.
- `retry` must decide on a new id or the same id.
- Resolution:
  - Generate ids as `SABnzbd_nzo_` plus 8 characters from `[a-z0-9_]`. Keep the prefix in case a client pattern-matches it; none was found.
  - Persist jobs and history in the server's database (the web-stack research owns the choice).
  - Mirror SABnzbd on retry (new id, old row replaced). The arrs never call retry, and LunaSea reads the id from the reply.

**H5. The category model shared with integrated search.**

- Categories have `name`, `dir`, `pp`, `script`, `priority` (-100 inherits) and `order`, and `*` is the mandatory Default. Unknown names fall back to `*`.
- The arrs match category names exactly and case-sensitively, and fail Test if theirs is missing. Prowlarr fails if any mapped category is missing.
- Because the server also runs indexer search, the same category table should drive both. This removes the Prowlarr-side mapping the operator wants to avoid.
- Resolution:
  - One category table, served by `get_cats`, `get_config&section=categories`, and the `categories` and `misc` sections of `get_config`.
  - Auto-create a category when an arr adds with an unknown `cat`? Not by default (SABnzbd maps it to `*`). Offer it as an open question.
  - Emit `misc` with `complete_dir`, `download_dir`, `pre_check: 0`, `history_retention_option: "all"`, `history_retention_number: 0`, `history_retention: ""`, `no_dupes`, `api_key`, `nzb_key`, `replace_spaces: 0`, `replace_dots: 0`, `url_base`, `enable_tv_sorting: 0`, `enable_movie_sorting: 0`, `enable_date_sorting: 0`. Leave out `sorters`.

**H6. The auth and error surface.**

- Real 4.5.4 answers a bad or missing key with a 403 plain-text body. HA, Homarr and Organizr then fail their connection test correctly. The arrs show "Unable to connect ... 403", and Medusa's JSON text match never fires.
- A 200 JSON error would improve the arrs' message, but **would pass Homarr's ping test with a wrong key**.
- Resolution:
  - Mirror 4.5.4 exactly: 403, `text/html;charset=utf-8`, and the body `API Key Incorrect` or `API Key Required`.
  - Keep two keys with level 1, 2 and 3 gating.
  - `version` and `auth` work without a key.
  - Skip the hostname whitelist (see open questions).
  - Serve `/api`, `/api/`, `<url_base>/api` and `/sabnzbd/api` by default.

**H7. Request parsing breadth.**

- Requests come as GET or POST, with parameters merged from the query, a urlencoded body and multipart. File parts are named `name` or `nzbfile`. POSTs may have an empty body. For repeated params the first one wins, and lists are comma-separated.
- Names may carry `{{password}}` or `password=` suffixes, and uploads may be compressed.
- `addurl` means a server-side fetch with retry, plus a placeholder `Grabbing` slot.
- Resolution: one extractor that builds a typed `ApiRequest` enum (one variant per mode and sub-action) at the HTTP boundary.
  - Parsing failures map to SABnzbd's exact error strings.
  - `addurl` reuses the indexer HTTP client from the Prowlarr half, with the same rate limits and the same indexer credentials.
  - Support `.nzb` and `.nzb.gz` first. Add zip, rar, 7z and bz2 later and list them as gaps.

**H8. Duplicate policy.**

- The arrs read an empty `nzo_ids` as "rejected".
- Resolution:
  - Implement `no_dupes` 0, 1 and 3 against history, using an NZB content hash plus the job name (SABnzbd uses the md5 of the NZB, `md5sum`, plus the name).
  - Against the queue, add the job paused with the `ALTERNATIVE` label.
  - Default 0 (off), as 4.5.4 does.

**H9. Persistent statistics.**

- `server_stats` (per-server and per-day byte totals, articles tried and succeeded) and the history `day_size`, `week_size`, `month_size` and `total_size` need durable byte accounting per server per day.
- exportarr and LunaSea need them; HA shows them.
- Resolution: a daily counters table, updated from the engine's per-server byte events.

**H10. Queue arithmetic and controls.**

- The queue needs `noofslots` vs `noofslots_total` semantics (T2), paging and filters, Force overriding global pause, `timeleft` from the current rate, `pause_int` for timed pause, and `speedlimit` as a percent of a configured max.
- Resolution:
  - Compute everything from one queue snapshot per request.
  - Keep a configured `bandwidth_max`, so that a percent limit means something. SABnzbd needs it too.

**H11. XML output.** No client found uses it. Resolution: return `Format not supported`-style errors for now, or a generic serialiser later. Defer.

**H12. Long-tail modes.** These are `rss*`, orphans, `browse`, `showlog`, `test_*`, `eval_sort`, `restart*`, `move_nzf_bulk` and `delete_nzf`. Resolution: answer `{"status":false,"error":"not implemented"}`, which is what 4.5.4 does for an unknown mode. No surveyed client calls them.

### Proposed MVP tiers

- **Tier 1** (every *arr app, Prowlarr, NZBHydra2, HA, Homepage, Homarr, Organizr, Dashy, Heimdall, exportarr, Mylar, LazyLibrarian, Medusa):
  - `version`, `auth`
  - `get_config` (with `section` and `keyword` filters), `get_cats`, `get_scripts` (empty list), `fullstatus` and `status`
  - `addfile`, `addurl`
  - `queue` (with filters) and its `delete`, `pause`, `resume` and `priority` actions
  - `history` and `history&name=delete`
  - `pause`, `resume`
  - `config&name=speedlimit`
  - `translate`, `warnings` (empty), `server_stats`
- **Tier 2** (LunaSea, nzb360, power users):
  - `switch`, `change_cat`, `change_script`, `change_opts`, `queue&name=rename|sort|change_complete_action|purge`
  - `retry`, `retry_all`, `get_files`
  - `config&name=set_pause`, `history&name=mark_as_completed`
  - `set_config` and `del_config` for categories and a few `misc` keys
  - `addlocalfile`
- **Tier 3**: everything else answers `not implemented`.

### Conformance tests from the fixtures

- **What to compare.** Use the fixtures for shape and type comparison (key sets and JSON types), status codes and content types.
- **What to ignore.** Do not compare values: they contain this run's paths, epochs, keys (all throwaway) and load averages.
- **Inputs used.**
  - The jobs came from `serve --synthetic "Show.S01E01.720p.mkv:300000" --synthetic "Show.S01E01.nfo:1200"` at the default seed and part size. That gives the same NZB every time.
  - "Broken" is that NZB with `@fusenet.test` replaced by `@missing.test`.
- **Excluded.** `shutdown.body` is a note, because SABnzbd exited before sending its body.
- **No mocks.** The fixtures are recorded real responses. The plan should test the emulator against them end-to-end by running the real server and driving it over HTTP.

### Licensing note

- Nothing here requires copying SABnzbd or *arr code or data files.
- Field names, status strings, error strings and URL shapes are interface facts that clients depend on.
- The fixtures are output recorded from a GPL program. They contain a few SABnzbd UI strings (warning texts and the hostname-check message). They are test data, not shipped code, so the risk is low. Keep them out of release artifacts.

---

## Open questions for the operator (each with a recommended default)

1. **Version string reported by `mode=version`.** Recommend a fixed compatibility version, `"4.5.0"`. It passes every regex, PEP 440 and `split('.')` check, and turns on Mylar's `nzo_ids` path. Report fusenet's own version in an extra field (for example `fusenet_version`) and in the UI.
2. **Bad-key response.** Recommend mirroring 4.5.4 exactly: 403 plain text. The alternative (200 JSON) gives nicer arr errors but lets Homarr's test pass with a wrong key.
3. **Unknown `cat` on add.** Recommend mapping it to `*` like SABnzbd, plus an opt-in "auto-create categories added by clients" setting.
4. **Hostname verification.** Recommend not implementing it. API-key auth already covers the threat, and it is the top Docker support issue for SABnzbd. Revisit if the UI uses cookie auth.
5. **Retry id.** Recommend a new id, as SABnzbd does.
6. **nzo_id prefix.** Recommend keeping `SABnzbd_nzo_` for maximum compatibility, even though it names another product.
7. **XML output.** Recommend deferring it; no surveyed client uses it.
8. **NZBGet JSON-RPC.** Recommend not doing it in the MVP (section 4).
9. **Compressed NZB uploads beyond `.gz`.** Recommend `.nzb` and `.gz` in the MVP, with zip, rar and 7z later. The arrs and Prowlarr send plain NZBs.
10. **nzb360.** It is closed source and its calls are unknown. Recommend treating it as a Tier 2 target, verified by a manual test against the finished server before claiming support.
