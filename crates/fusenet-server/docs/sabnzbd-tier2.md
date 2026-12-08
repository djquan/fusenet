# SABnzbd Tier 2 (M9)

The SABnzbd half of M9 of [the plan](../../../docs/web-server/plan.md) ("SABnzbd API tiers", the Tier 2 row): the modes that dashboards and apps use past the queue and the history, and `GET /metrics`. [The README](../README.md) says how a request reaches them (`sab::plan`, a `Need`, the dispatcher and the config writer); this file says what each mode answers, what it does, what the plan left open and which tests hold it. Paths are relative to `crates/fusenet-server`.

| Section | Modes |
| --- | --- |
| [`set_config` and `del_config`](#set_config-and-del_config) | `set_config`, `del_config`: a category and the `misc` keywords of the allowlist |
| [The queue and job edits](#the-queue-and-job-edits) | `queue` `rename`, `sort`, `purge`, `change_complete_action`; `switch`, `change_cat`, `change_opts`, `change_script` |
| [The reads and the history side](#the-reads-and-the-history-side) | `get_files`, `get_scripts`, `translate`, `warnings`, `retry`, `retry_all`, `history` `mark_as_completed` |
| [`addlocalfile`](#addlocalfile) | `addlocalfile`, with the descriptor check |
| [Metrics](#metrics) | `GET /metrics` |
| [Conformance and the journey](#conformance-and-the-journey) | The recordings that replay, and the verify journey |

`server_stats`, `config` `speedlimit` and `set_pause`, and the queue and history actions of Tier 1 are older and are in [the README](../README.md#the-server-step-and-the-numbers-m5).

## `set_config` and `del_config`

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

`del_config` takes `section=categories` and a `keyword`. Every other section, keyword and field is `{"status":false,"error":"not allowed"}` and changes nothing: `servers`, `rss`, `sorters`, a category's `script`, `order` and `newzbin` (one of them in a request refuses the whole request), `complete_dir`, `download_dir`, `scripts_dir`, `local_roots`, `watch_dir`, `addurl_allowed_hosts`, every key, password and auth setting, a keyword that does not exist, and a keyword in another case. A repeated parameter counts once, its first value. `set_config_default` takes the same list and resets only what `set_config` may write ([Tier 3](sabnzbd-tier3.md#get_config-in-full-and-set_config_default)).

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
- **No `value` is in the log.** The debug request line holds the URI, and `redact.rs` blanks the `value` of any line that carries `mode=set_config`, refused or accepted, whatever its keyword (HP21). A keyword the server refuses is the kind that holds a secret (`password`, `api_key`), so a list of secret keywords could not be complete. The keyword and the status stay in the line, and an accepted value is in the settings file. `serve_secrets.rs` and the unit tests of `redact.rs` hold it.

### Tests

| File | What it proves |
| --- | --- |
| `tests/sab_set_config.rs` | The allowlist as the mapping reads it: who may call, every allowed keyword and the values each takes, every disallowed name the plan lists, another case, a missing or empty parameter, a repeated one, a dir of `../x`, `/abs`, `a//b`, `.`, an empty string, a NUL and a 256-byte name, and that no refusal repeats its value |
| `tests/config_edit.rs` | `apply` on documents (comments, order and decor kept, a key set to what it was changes no byte, inline `category = [..]` and a missing table, the retention table), and on a real file through the writer: a change is live when the writer answers, a refused change leaves the file and the live settings, 32 changes at once all land |
| `tests/sab_answers.rs` | `get_config` has `download_free`, `bandwidth_max` and `default_pp` with the types `set_config` answers with |
| `fusenet-cli`: `serve_config_edit.rs` | The binary on a commented file, the categories: each field changes its own lines and no others, a refusal leaves the file byte for byte, a name in another case, `*`, a restart, the NZB key, 32 edits at once, a file changed behind the server's back, live apply to the next add, an arr's category check, and no refused value in an answer or the log |
| `fusenet-cli`: `serve_config_misc.rs` | The binary on a commented file, the misc keywords: each keyword changes its own line and no other and answers as `get_config` shows it, a keyword off the list or a value it does not take leaves the file as it was, a count while history is kept for ever, live apply to the next add and the next limit, an arr's check of the retention, a restart, a file changed behind the server's back, and misc and category edits at once |
| `fusenet-cli`: `sab_conformance.rs` | The recorded `set_config_*`, `dup_set_*` and `delete_config_category` replay with 4.5.4's shapes, and the duplicate policies of HP14 are set through `set_config` |

## The queue and job edits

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
| `queue` `purge` (and `delete` with `value=all`) `search` `del_files` | `{"status":<any>,"nzo_ids":[...]}` | Every job the queue lists (the `queue` view's rule, so not one the engine is verifying or unpacking) whose name has `search` in it, any case, through `Dispatcher::delete_queued`. An empty queue is `{"status":false,"nzo_ids":[]}` |
| `queue` `change_complete_action` `value` | `{"status":true}`, or `not implemented` | `shutdown_pc`, `hibernate_pc`, `standby_pc` and `shutdown_program` are not implemented. Any other value sets nothing |
| `switch` `value` `value2` | `{"result":{"position":n,"priority":p}}` | Job `value` takes the place of job `value2`, or of the job at index `value2` when it is a number, and that place's priority. -1 and 0 for no such job, the same job twice, and no such index (`domain::order::switch`) |
| `change_cat` `value` `value2` | `{"status":<found>}` | A comma list of ids. The category (any case, `*` and a name that is no category are `*`), its `pp`, its priority and its script (from M11), and the folder in its directory until the engine has a work directory (`JobRow::set_category`) |
| `change_opts` `value` `value2` | `{"status":<found>}` | A comma list of ids and a `pp` of digits (`JobRow::set_pp`); more than 3 is 3, as `pp_to_opts` has it. No ids or no digits is `item does not exist` |
| `change_script` `value` `value2` | `{"status":<found>}` | A comma list of ids. `None` in any case takes the script away; a name is taken only when a fresh listing of `scripts_dir` holds it, exactly (`JobRow::set_script`). Any other name, `Default` included, is `{"status":false}` and changes nothing. M11; [the script contract](../../../docs/web-server/research/scripts.md) |

`found` is whether the queue lists a job the edit could act on, as 4.5.4's `bool(result > 0)`. A job in history, and one the engine finished that the server is moving, are not in the queue: `JobRow::rename`, `set_category` and `set_pp` are `JobMoved` there, and so is the one with `Store::rename` that asks for a folder for a job with no NZB.

Decisions the plan left open:

- **A folder follows a name or a category only while the engine has no work directory** for the job's NZB (`<work_dir>/<content>`), and the dispatcher decides it: only the task that starts jobs can say that no job begins between the look and the write. A rename takes the first free folder for the new name (`Store::retarget`'s rule: `name`, `name.1`, ...) and a category change the first free folder of that name in the category's directory. After that the name and the category are what the queue and history show, and the job finishes in the folder it began in, in the directory of the category it had. History's `name` is the folder, so the arrs find it as they did. A job with no NZB yet has no folder; it is named and categorised when its NZB comes.
- **`rename` names the job as an add does** (`name_job`): control characters become spaces, the name is cut at 1,024 bytes, `name/password`, `name{{password}}` and `name password=x` give the name and a password, and a name of blanks is `{"status":false}`. With a `value3` the passwords are that one and the one the name carried, in that order, and an empty `value3` clears them; 4.5.4 does not look for a password in the name when `value3` is given, and fusenet never shows a password form in a name.
- **`change_cat` gives what the category says, whatever the job had** (4.5.4's `cat_to_opts`): its `pp` and its priority, placed as `queue` `priority` places a job. `choose` of the add path does the resolving.
- **`pp` and passwords reach the engine at the job's next submit,** because they are options of the engine's job. A running job finishes with the ones it began with unless it is paused and resumed.
- **`change_script` takes what 4.5.4's `is_valid_script` takes** (M11): a name in the listing of `scripts_dir`, read again for each request. A script it does not know is `{"status":false}` with no `error`, as in 4.5.4 (`_api_change_script` has no text for it). A job in its server step keeps the script it has.
- **`change_complete_action` cannot shut anything down,** so the four words that would are `not implemented`. 4.5.4 would store any of them; every other value is `{"status":true}` there and here.
- **Queue order.** The queue is the jobs that are not in history or in their server step, in dispatch order (priority, then position). `Store::reorder` reads them in the writer's transaction, asks a pure plan for the new order and writes positions 1 to n and the priorities that changed. A job the engine is verifying or unpacking still counts as a place in that order, so `switch`'s index is off by those jobs while they run, as the position that `queue` `priority` says is.
- **`sort`.** `remaining` is the share of the bytes left from the bytes the row had when the job last stopped (the running job's live bytes are the engine's), and a job of no bytes has all of it. `avg_age` leaves the order as it is: the age of the posts is in no row, and the queue's `avg_age` is `-`.
- **`switch`.** A job takes the priority of the place it goes to, which for a queue in priority order is what 4.5.4's look at the job below the place comes to. A negative index is no place: Python counts it from the end and then leaves the job out of the order of its priority. A switch does not suspend the job the engine runs for a job that is now before it; a higher priority does, as the rule has it.
- **`purge` keeps files unless `del_files` is set.** 4.5.4's purge ignores `del_files` and always takes the data. It cancels the job the engine downloads, and the engine removes the work directory of a job it cancels. `queue` `delete` with `value=all` is the same operation, with the same rules ([Tier 3](sabnzbd-tier3.md#the-bulk-deletes)).

### Tests

| File | What it proves |
| --- | --- |
| `tests/sab_job_edit.rs` | The reader of each of the eight: every parameter shape, lists with blanks, an empty `value3`, an index that is a number, a pp past 3, a missing or non-integer value, the four shutdown words in any case, and the answers |
| `tests/queue_order.rs` | `sort` by each key and way, ties in both directions, priorities kept, the keys and directions read; `switch` up and down, to a priority, to an index (the recorded `switch_to_index`), to no place; and every job to every place of a queue of four priorities, which stays in priority order with only that job changed |
| `tests/job_edit.rs` | The store: `set_pp`, `rename` and `change_category` on every stage the queue lists leave the rest of the row alone, a folder asked for is picked as `retarget` picks it (taken, another case, on disk, the job's own), a job with no NZB that asks for one is refused, a category change places the job as `set_priority` does; `reorder` is one command, renumbers, leaves history and the server step alone, and a plan of none writes nothing |
| `src/domain/lifecycle/tests.rs`, `tests/lifecycle.rs` | `rename`, `set_category` and `set_pp` start from the stages the queue lists and from no other, and a refused one changes nothing |
| `fusenet-cli`: `serve_job_edit.rs` | The binary, one job at a time: `change_opts`, `change_complete_action`, `rename` and `change_cat`, their answers and what `mode=queue` and `mode=history` show afterwards, an arr's category filter after `change_cat`, a job whose category makes it high ahead of the normal ones, the folder of a job after a rename and a category change before and after the engine begins, and the NZB key refused by every mode |
| `fusenet-cli`: `serve_queue_edit.rs` | The binary, the queue as a whole: `sort` by name and size and `switch` across priorities, neither stopping the job the engine downloads, `purge` of every job, by `search` and of a downloading job, history left alone, work directories kept and taken, and the NZB key refused by every mode |
| `fusenet-cli`: `sab_conformance.rs` | The ten recordings of these modes replay through the binary and match |

## The reads and the history side

`get_files`, `get_scripts`, `translate`, `warnings`, `retry`, `retry_all` and `history` `mark_as_completed` answer as 4.5.4's `api.py` does, with the shapes of `fixtures/sabnzbd-api/` (`get_files*`, `get_scripts`, `translate_ping`, `warnings`, `retry_*`, `history_mark_completed`) where a recording exists and the source where it does not. `http/sab/{info,files,retry}.rs` are the mapping, `http/read.rs` and `http/api.rs` read the store and call it, and `retry.rs` is what a retry does beside the row.

| Mode | Answer |
| --- | --- |
| `get_files&value=<id>` | `{"files":[{filename,mbleft,mb,bytes,age,nzf_id,status}]}`. `value` missing is `expects one parameter`; a job that is not on the queue answers `{"files":[]}` |
| `get_scripts` | `{"scripts":["None",<scripts>]}`, a fresh listing of `scripts_dir`; `{"scripts":[]}` with no folder to read |
| `translate&value=<text>` | `{"value":"<text>"}` |
| `warnings`, `warnings&name=show` | `{"warnings":[{type,text,time,origin}]}`, oldest first. Any other `name` but `clear` is `not implemented` |
| `warnings&name=clear` | Deletes them and answers `{"status":true}` |
| `retry&value=<id>[&password=<pw>]` | `{"status":true,"nzo_id":"<new id>"}`, the job's own id when its script runs again, or `{"status":false,"error":"item does not exist"}` |
| `retry_all` | `{"status":["<id>",...]}`, a new id for each job downloaded again and its own for each script run again; `{"status":[]}` when nothing is failed |
| `history&name=mark_as_completed&value=<ids>` | `{"status":true}` for any ids; no id is `expects one parameter` |

```mermaid
flowchart TB
  r["retry id"] --> f{"a failed job?"}
  f -->|"no, or its NZB file is gone"| none["item does not exist"]
  f -->|"its script failed, its folder is there"| s["Store::run_script_again: Moving, same id"]
  s --> sw["Dispatcher::wake: the server step runs the script"]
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

- **`get_files` reads the stored NZB.** It takes one of the two parse places the add path shares (`Parses`, [HP16](../../../docs/web-server/plan.md)) and lists a job that is waiting, held or active and not in its server step; a job being moved, in history, still fetching its NZB, whose NZB file is gone or whose id is no job answers an empty list, as `NzbQueue.get_nzo` finds nothing. Every file is `active` with all of its size left (`mbleft` is `mb`), because the server keeps no per-file progress; SABnzbd's `finished` and `queued` do not exist here. The engine has a per-file snapshot (`JobControl::files`) for the job it runs, which a later change can use for the running job. `mb` and `mbleft` are MiB with two decimals of the sum of the file's articles, as the queue's are; `bytes` is that sum with `.00`; `age` is `format::age` of the NZB's date for the file, and `0m` when the date is missing or ahead; `filename` is the name the subject gives, else the subject.
- **An `nzf_id`** is `SABnzbd_nzf_` and 8 of `a-z0-9`: the first 8 bytes of the SHA-256 of `nzf`, the NZB's digest and the file's index in 4 little-endian bytes, each modulo 36. It is the same for the same file whenever it is asked and across a restart, and two jobs of one NZB list the same ids.
- **`get_scripts` lists `scripts_dir`** (M11). 4.5.4 lists the script folder with `None` first, and nothing at all when no folder is set or it cannot be read, which is what the recording has; fusenet does the same. Which files are scripts is [the script contract](../../../docs/web-server/research/scripts.md)'s: regular files with an execute bit, not hidden, and a link only when it stays inside the folder.
- **`translate`** gives the text back, an empty or missing one as `""`: `T()` in English is the identity.
- **`warnings`** lists every row of the `warning` table (the hourly prune keeps 1,000), where `fullstatus` shows the newest 20 and 4.5.4 keeps 20. `name=clear` answers `{"status":true}`: `GUIHandler.clear()` hands `report()` no data, so the answer is a bare status, not the empty list that the research table had.
- **`retry_all` answers a list.** The research table and the unit brief had `{"status":true}`, and no recording has it; `_api_retry_all` of 4.5.4 is `report(keyword="status", data=nzo_ids)`, which is the list of the new ids under `status` (SABnzbd puts `null` there for a retry that failed, and this build leaves it out). It retries every failed row that history lists, newest first, in pages of the history's cap, and passes over a job a retry refuses.
- **A retry of a failed script runs the script again.** A job whose script failed it has its files whole in its published folder. While that folder is there, a retry keeps the job's id, puts it back in its server step with nothing to rename (it sets the permissions again) and runs the category's script on the folder once more: exit 0 completes the job, anything else fails it again with the new line. Nothing is downloaded, and no second copy is published beside the first, which a new job would make (the folder name is taken, so it would get `.1`). The answer's `nzo_id` is the job's own id, which a client that reads the id finds as before, and `password` is not used, since nothing is unpacked. The arrs never call `retry` ([the plan](../../../docs/web-server/plan.md)). The server step's stage log is new: the Moving and Script lines of this run, without the download's. With the folder gone, the retry downloads the job again as any other failure does. A job whose script runs again is in the queue, as any job in its server step is, and the Web UI says "Running the script again for {name}."
- **A retry keeps the job as it was.** The new job has the old NZB and target (a folder the engine already numbered is not picked again), category, priority, `pp` and passwords, is not paused, has no strikes and no label, is last in the queue and is not judged by `no_dupes` again. A failed fetch re-enters Grabbing with the link and the key it was added with, so a retry never reaches further than the add did. `password` goes first in the list, once.
- **A discard that cannot happen leaves the old row.** The engine discards the work directory of a `journal_untrusted` job before the new row exists. With no engine, or a directory the engine will not discard (another process holds its journal), the answer is an error of fusenet's own (`the work folder of the job could not be discarded, so it was not retried`) and nothing changes, so the retry can be asked for again. A job whose NZB another unfinished job has keeps its directory: the power-loss rule discarded that job's directory too, and what is in it now is that job's own.
- **A retry of an archived failed job works** and comes back unarchived; 4.5.4 answers `item does not exist` for a job `mark_as_completed` marked, because its folder is gone. An NZB uploaded with a retry (`nzbfile`) is not built, since no surveyed client sends one, and is `not implemented`.
- **`mark_as_completed` archives.** 4.5.4 sets the row's status to Completed and removes the incomplete folder of a failed job. A completed outcome here promises that every file is in `storage`, so a failed job cannot become one without lying about files. The closest honest thing is the archive: a failed row that history lists leaves the list a client reads for failures and stays a `Failed` record in `archive=1`, and what the engine kept is discarded as a history delete with files discards it. The folder a failed job's server step published to (its script failed, or the files could not all be put in place) stays, as 4.5.4 removes only the incomplete folder. A completed job, a job in the queue, an archived one and an id that is no job are left alone, and the answer is `{"status":true}` for any ids.

### Tests

| File | What it proves |
| --- | --- |
| `tests/sab_info.rs` | `translate` for every kind of value, `get_scripts`, the `warnings` request and its answers, the read of the store (all rows, oldest first, the newest 1,000 of 1,010, not the twenty `fullstatus` shows) and the clear |
| `tests/sab_files.rs` | The request, the answer to the byte (key order, `mb`, `bytes`, `age`, the ids and their pinned derivation), each stage of a job against a real store, an NZB that is gone or damaged, two jobs of one NZB, and that the read holds one of the two parse places |
| `tests/sab_retry.rs`, `tests/sab_mark_completed.rs` | What `retry`, `retry_all` and `mark_as_completed` read of a request, and their answers |
| `tests/retry.rs` | A real engine and news server: a failed download retried under a new id with its NZB and target that completes by fetching only what was missing; the queue place, the password list; an untrusted journal discarded first (the marker file gone, every article fetched again), a discard that fails or has no engine leaving the old row, a directory another job shares kept; a failed fetch back to Grabbing with its link and key, again and again, and with the key it had; a job that is not failed, an NZB that is gone, an archived row; a retry racing a delete; `retry_all` over six failures, with three it must pass over, with a failed fetch, and over 1,005 rows |
| `tests/mark_completed.rs` | A failed job archived with its work directory gone, a completed job and a job in the queue untouched, a mix of ids, a failed fetch, a directory another job shares kept, one the engine will not discard |
| `fusenet-cli`: `serve_scripts.rs` | A real script that fails, retried from History and through `mode=retry`: it runs again on the published folder, fails again with its new line, then completes, under the job's own id; the news server's BODY count does not move and `tv/` holds one folder |
| `fusenet-cli`: `serve_files_warnings.rs`, `serve_retry.rs`, `sab_conformance.rs` | The binary: warnings listed and cleared (one a refused key wrote), `translate`, `get_scripts`, `get_files` of a queued, a completed and a missing job and ids that survive a restart; `retry` of a failed download, a failed fetch and a duplicate `no_dupes` failed, a job that is not failed, an NZB that is gone, an upload; `retry_all` and `mark_as_completed`; and the 8 recordings of this unit replayed |

## `addlocalfile`

`mode=addlocalfile&name=<path>` adds an NZB that is a file on the server's disk, as an upload does, and leaves the file where it is. It is the full key's, where 4.5.4 gives it level 1, because it reads a path the caller chose (plan S-B15), and it reads only under `[downloads] local_roots`, which is empty until the file lists a root. `http/sab/request.rs` reads the request, `http/sab/add.rs` writes the answers, `Adder::local` adds, and `add/local.rs` (`open`, `is_under`, `Refused`) says which paths may be read.

```mermaid
flowchart TB
  req["addlocalfile, name = path"] --> key{"the full key?"}
  key -->|"no"| deny["403, as for any mode of the full key"]
  key -->|"yes"| roots{"local_roots not empty, path absolute?"}
  roots -->|"no"| ref["file does not exist"]
  roots -->|"yes"| real["canonicalize the path"]
  real -->|"fails, or not under a root"| ref
  real --> walk["open the root, then each folder on the way in the one before it: O_NOFOLLOW"]
  walk -->|"fails"| ref
  walk --> open["open the last name in its folder: O_NOFOLLOW, O_NONBLOCK"]
  open -->|"fails, or not a regular file"| ref
  open -->|"a regular file"| add["Adder::local: gunzip, parse, add the job"]
```

| Request | Answer |
| --- | --- |
| The NZB key, a feed key, no key | The 403 of any mode of the full key |
| The full key and a path that may not be read, for any reason, or no `local_roots` | `{"status":false,"error":"file does not exist"}` |
| No `name` | `{"status":false,"error":"expects one parameter"}` |
| A file that is no NZB | `{"status":false,"nzo_ids":[]}`, as an upload |
| An NZB | `{"status":true,"nzo_ids":["<id>"]}` |

Decisions the plan left open:

- **The canonical path decides.** The full key, a non-empty `[downloads] local_roots`, and a path that is absolute and canonicalizes under a root; so a link that ends under a root is as good as its target, and one that ends outside is refused.
- **The file is reached from its root.** The real path is not opened as a path: the root is opened, then each folder on the way in the one before it, and the file in the last, all with `O_NOFOLLOW` (through `rustix`), and the descriptor must be a regular file. A folder swapped for a link after the path was judged is not walked through, which the race tests in `tests/add_local.rs` hold with real renames. A folder moved out of the root once the walk has opened it is still walked: what opens was reached from the root without a link, not kept below it, as a hard link to a file outside would be. Each root the path is under is tried in turn. On Linux a folder on the way is opened with `O_PATH`, so one that fusenet may search but not list is passed through, as a path would be.
- **One refusal, whatever the reason.** `{"status":false,"error":"file does not exist"}` is 4.5.4's text for a path that is not there. It comes with one `auth` warning row for the source address a minute and no path in it or in the log.
- **The extension is not looked at.** A file that is no NZB is `{"status":false,"nzo_ids":[]}`, as an upload is.
- **Naming.** The job is named by `nzbname`, else by the name that was asked for (a link's own name, not its target's), else by the title, and its source is the real path.

### Tests

| File | What it proves |
| --- | --- |
| `tests/add_local.rs` | `addlocalfile`'s rules against real trees: the table of paths against roots, links that leave and stay, a root that is a link or a file, a FIFO, a socket, a directory, devices and files of `/proc`, the add (source, name, options, gzip, the cap, no NZB), and two race tests that swap a directory and a file for a link to an outside file with real renames while the files are opened. The unit test in `src/unfollowed.rs` holds the flags to their names, and the one in `src/add/local.rs` a folder moved out of the root once the walk opened it |
| `tests/sab_add_local.rs` | The mapping of the mode: the full key only, the path as given, the answers |
| `fusenet-cli`: `serve_addlocalfile.rs` | The binary: a local NZB downloads and stays untouched, the options of an upload apply, only the full key adds, twelve kinds of refused path answer the same bytes and none is named by the answer, the log or a warning row, and a folder swapped for a link under 300 requests never adds the outside file |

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
| `fusenet_indexer_cache_bytes` | gauge | `cache` `responses` or `searches`: the bytes each of the indexer client's caches holds, as it counts them, each at most 8 MiB (HP16) |

Decisions the plan left open:

- **The counters are sums of `server_day`.** A row only ever grows, so the sum over every day never falls. A server in the settings with no row is at zero, so its series exists before its first byte, and a server that was removed but has rows still counts. `articles_total` has `requested` for the articles the server was asked for and `received` for those that arrived intact.
- **Seven days, by rows.** `fusenet_server_day_bytes` holds the 7 newest UTC days that have a row, for any server, and a series only where a server has a row that day. At most 7 times the servers, and never a label per job, path or release.
- **No indexer queries.** `indexer_event` is pruned at 90 days, so a count of it falls now and then, which a counter must not do. `fusenet_indexer_grabs_total` counts `grab` rows with `ok = 1`, cache hits included, and the ones of them the 90-day prune removed, which `grab_pruned` keeps a count of, for each indexer in the settings (zero for one that has served none). The grabs of an indexer that was removed have no name to show and are left out.
- **History is a gauge.** Retention deletes rows, so `fusenet_history_jobs` is the rows there now, archived or not. `fusenet_queue_paused` is the user's pause, as `mode=queue` says it; a disk hold does not set it.
- **Names are summed.** Two servers with one name, which the file allows when only one gives it, are one series, and so are two indexers. A name with a quote, a backslash, a newline, braces or text that is not ASCII comes back as it went in from the strict reader of the tests, and from `prometheus_client`'s parser when the real binary's text was read by hand.
- **A store that cannot be read is a 500 with an empty body** and a warning in the log, as the SABnzbd answers do.
- **Nothing else is in the text.** No path, key, password, job name or address: the numbers have no field that holds one, and `serve_secrets.rs` greps every credential's answer for `/metrics` as for the rest.

### Tests

| File | What it proves |
| --- | --- |
| `tests/metrics.rs`, `tests/support/prometheus.rs` | The renderer and the stage of a job. `prometheus.rs` is a strict reader of format 0.0.4 (one HELP and TYPE before the first sample, a family's samples together, no series twice, finite numbers, `_total` on a counter, three escapes), which the first module of the file holds to 26 documents that break a rule. The rest holds the renderer to: every metric declared once, a series for every stage at zero, the counters as sums, the 7-day window across a gap, 40 servers by 30 days, servers that share a name, counts past 2^53, and sixteen hostile names (80,000 characters among them) that come back as they went in |
| `tests/metrics_store.rs` | `Store::scrape` on a real store, with 40 jobs finishing under it |
| `fusenet-cli`: `serve_metrics.rs`, `serve_secrets.rs` | The binary: the content type, the three ways of sending the full key and 401 with no body for the NZB key, the feed key, a wrong key and none, a `url_base`, every series at zero before a job, the news server's own byte and article counts after a real job, a job downloading with a speed and a pause, a server and an indexer named with a quote, a backslash and a newline that looks like a metric line, no key, password or path in the text, and twenty scrapes at once; and `serve_secrets.rs` greps every credential's answer for `/metrics` as for the rest |

## Conformance and the journey

`REPLAYED_M9` (`tests/support/replay.rs`) lists the 27 recorded requests of these modes: the edits of the queue and of a job, `retry` and `mark_as_completed`, `get_files`, `get_scripts`, `translate`, `warnings`, `addlocalfile`, and `set_config` and `del_config`. They need a dispatcher and a settings file, so only the running binary replays them (`fusenet-cli/tests/sab_conformance.rs`, `every_tier_2_fixture_matches_its_recording_or_deviates_on_purpose_through_the_binary`), each against a job or a file made for it, and compares the status, the content type and the JSON type tree with the recording: 26 match and 1 deviates, `set_config_server`, whose reason is in `tests/sab-deviations.toml`. The recordings of Tier 3 are M11's, and all twelve replay in `fusenet-cli/tests/sab_conformance_m11.rs` ([Tier 3](sabnzbd-tier3.md#replaying-the-recordings)). Two differences from 4.5.4 are deliberate and no replay shows them, since the replay compares types and sends the full key: `addlocalfile` needs the full key, and `set_config` of a keyword that does not exist is `not allowed`, where 4.5.4 says `Config item does not exist`.

The verify journey `serve-tier2` (`.claude/skills/verify/scripts/serve-tier2.sh`, [its map](../../../.claude/skills/verify/features/serve-tier2.md)) drives the real binary with `curl` and `jq` through `translate`, `warnings` (a refused key listed and cleared), `server_stats` against the news server's own count, `get_files`, `rename` and `change_cat` of a waiting job, `set_config` and `del_config` of a category and of the misc keywords, the refusals and the file that stays as it was, `retry` of a job that failed on a folder it could not make, `addlocalfile` under a root, and `/metrics`.
