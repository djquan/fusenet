# SABnzbd Tier 3 (M11)

The SABnzbd half of M11 of [the plan](../../../docs/web-server/plan.md) ("SABnzbd API tiers", the Tier 3 row, and M11): the full surface of 4.5.4, past the modes that clients use. [The README](../README.md) says how a request reaches a mode (`sab::plan`, a `Need`, the dispatcher and the config writer); this file says what each part of M11 answers, what the plan left open and which tests hold it. Paths are relative to `crates/fusenet-server`. Each part of M11 has a section here, and a part that is not here is not built.

| Section | What |
| --- | --- |
| [Output as XML](#output-as-xml) | `output=xml` for every mode, by one writer that knows no mode |
| [get_config in full and set_config_default](#get_config-in-full-and-set_config_default) | The 305 keys of 4.5.4's `get_config`, from one generated table and the settings, and the reset of a keyword that `set_config` may write |
| [Keys, server tests, backups and the modes that answer empty](#keys-server-tests-backups-and-the-modes-that-answer-empty) | `config&name=set_apikey`, `set_nzbkey`, `test_server`, `create_backup` and `regenerate_certs`, and the RSS, quota, sorting and notification modes, which answer what 4.5.4 answers with the feature absent |
| [The bulk deletes, the orphans and the modes that act on work in progress](#the-bulk-deletes-the-orphans-and-the-modes-that-act-on-work-in-progress) | `queue` `delete` with `all`, `history` `delete` with `all`, `failed` and `completed`, the five actions of `status` besides `fullstatus`, `fullstatus`'s `folders`, `disconnect`, `watched_now`, `cancel_pp`, `pause_pp`, `resume_pp`, `delete_nzf` and `move_nzf_bulk` |
| [The stop, the log and the folders of the machine](#the-stop-the-log-and-the-folders-of-the-machine) | `shutdown`, `restart`, `restart_repair`, `showlog`, `config&name=purge_log_files` and `browse`, the exit code a supervisor restarts on, and how the twelve recordings replay |

## Output as XML

`output=xml` answers every mode in the XML that `api.py` of 4.5.4 writes. Every answer is built as JSON (`SabAnswer::json`), and `SabAnswer::formatted` turns it into XML where it leaves the server, so a mode has no XML of its own and a mode added later has it at once.

```mermaid
flowchart LR
  req["GET or POST /api, output=xml"] --> plan["sab::plan: the key, then the mode"]
  plan -->|"Plan::Answer"| json["SabAnswer: JSON bytes"]
  plan -->|"Plan::Needs"| run["http/api.rs reads or does it"]
  run --> json
  json -->|"formatted(SabParams)"| gate{"output=xml,<br/>and the answer is JSON?"}
  gate -->|"no: a refusal, or another output"| out["the answer as it is"]
  gate -->|"yes"| xml["http/sab/xml.rs: one pass over the JSON"]
  xml --> out2["200, text/xml;charset=utf-8, the headers of a JSON answer"]
```

`SabAnswer::formatted` is called by the handler of rows 1 and 4 (`http/handlers.rs`), once, on whatever the mapping or `http/api.rs` made. It leaves an answer alone unless the request's first `output` is exactly `xml` and the answer's content type is JSON, so the 403 of a refusal is `text/html` plain text whatever the output (the recorded `err_wrong_key_xml`), and `output=XML`, `text` and a missing `output` are JSON. An answer that is JSON keeps its status: the 500 of a failure is `<result><status>False</status><error>internal error</error></result>` with status 500. The XML has the content type `text/xml;charset=utf-8` and the headers of a JSON answer (`Pragma: no-cache`, CORS for any origin, `X-Frame-Options: SameOrigin`).

### What the writer writes

`xml::from_json(json, status_is_element)` reads the JSON once, with serde visitors over `serde_json::Deserializer`, and writes as it reads. It builds no `serde_json::Value`, so it keeps the order of the document without the `preserve_order` feature (which would change the other crates), and what it holds besides its output is the depth of the document, which `serde_json` caps at 128. The output buffer is the only thing that grows with the answer.

```text
{"queue":{"version":"4.5.0","slots":[{"index":0,"labels":[]}],"paused":false}}

<?xml version="1.0" encoding="UTF-8" ?>
<queue><version>4.5.0</version>
<slots><slot><index>0</index>
<labels></labels>
</slot>
</slots>
<paused>False</paused>
</queue>

```

| JSON | XML, as `XmlOutputFactory` and `report` of 4.5.4 write it |
| --- | --- |
| Prolog | `<?xml version="1.0" encoding="UTF-8" ?>` and a line feed |
| An element | `<name>`, its content and `</name>` with a line feed. An object's members are its children, in the order of the document, and nothing is written between `<name>` and its first child |
| A bool | `True` or `False` |
| A number | Its digits, and for a float Python's `str` (`1e+16`, `1.5e-07`). No answer has a float: the sizes are text |
| A string | Escaped as `xml.sax.saxutils.escape` does it, which is what `xml_name` calls: `&`, `<` and `>`, and no quote |
| A null | Empty, `<meta></meta>`, as a member, and `None` as an item of a list, where Python writes `str(None)` |
| A list | One child for each item, named from the list's own name: `plural_to_single` of 4.5.4 for `categories` (`category`), `servers`, `rss` (`feed`), `scripts`, `warnings`, `files` and `jobs`, and else `slot` for an object, `list` for a list and `item` for the rest. An empty list is `<labels></labels>` |
| The end | One more line feed after the root, so a document ends with two |

The root is what `report` makes of the answer, which the JSON shows:

| JSON | Root | Because |
| --- | --- | --- |
| An object with one member | That member's element: `{"queue":{..}}` is `<queue>`, `{"version":"4.5.0"}` is `<version>` | `report(keyword="queue", data=..)` |
| `{"status":<bool>}` | `<result><status>True</status></result>` | `report()` with no data, and `report(keyword="", data={"status": ..})` of `rename` |
| `{"status":<bool>}` of `change_cat`, `change_opts` and `change_script` | `<status>True</status>` | `report(keyword="status", data=..)`: the JSON of the two is the same, so `STATUS_IS_ELEMENT` in `http/sab/reply.rs` names the three modes |
| Any other object, a list, or a scalar | `<result>` around it | `report(keyword="", data=..)` |

An object with two or more members, as `{"status":false,"error":".."}` and `{"status":true,"nzo_ids":[..]}` are, is `<result>`; so is `{}`. A one-member object whose member is `status` and not a bool, such as the `status` of `fullstatus`, is `<status>`. The writer holds the whole answer in `out` already, so it writes the root's element first and adds `<result>` in front, by one rotation of the buffer, when the document turns out to need it.

### Names and text that 4.5.4 would break

4.5.4 writes a key as the name of an element and a value as it is, so a news server named `usenet <x>`, a day key `2026-12-04` (`server_stats`) or a character from a job's name that XML forbids make a document that no parser takes. This writer makes it well formed, and writes what 4.5.4 writes for every key and value that is fine.

| Where | Rule | Example |
| --- | --- | --- |
| A key | Each character that XML 1.0 does not allow in a name, and the colon, is `_`. A name that cannot start with its first character gets a `_` before it. No key at all is `_` | `usenet <x>` is `usenet__x_`, `2026-12-04` is `_2026-12-04`, `a:b` is `a_b`, `` is `_` |
| A key and the table | The name is the key as it was made a name, so a key that is in `plural_to_single` is unchanged by the rule | `categories` still names `category` |
| Text | `&`, `<` and `>` are escaped, a carriage return is `&#13;` (a parser would read the character as a line feed), and a character that XML 1.0 does not allow (controls but tab, line feed and carriage return, and U+FFFE and U+FFFF) is U+FFFD | a control character in a job's name is U+FFFD |

Two keys can make one name (`a b` and `a_b`), which XML allows; the data is all there and the element names are the only thing that merges. In text, DEL, the C1 controls and the private use area are characters XML 1.0 allows and are written as they are.

### Decisions the plan left open

- **One writer over the JSON bytes, and not over the response structs.** The plan says the writer is generic "over the response structs". An answer is already JSON bytes in a `SabAnswer` when it reaches the handler, built in some thirty places, so a serializer over the structs would need each of them to keep its value until the output is known. Reading the bytes touches none of them, gives the XML of a mode that is added later, and cannot say what the JSON does not. The price is a second pass and, for a moment, the JSON and the XML of one answer in memory.
- **The escape is `saxutils.escape`.** `encoding.py` of 4.5.4 imports `escape` from `xml.sax.saxutils`, which escapes the three characters and not the quotes. Text is escaped only where an element holds it, and never in an attribute, so the quotes need no escape.
- **`mode=version` is the version alone in XML.** The JSON has `fusenet_version` beside the version (plan Q8), which makes the XML `<result><version>..</version><fusenet_version>..</fusenet_version></result>`. A client that asks for XML reads the text of the root as the version, as 4.5.4's `<version>4.5.4</version>` allows, so the XML is `<version>4.5.0</version>` and `version_xml` matches its recording. This is the one answer whose XML has less than its JSON.
- **The three modes of `<status>` are a list of names.** The JSON of `change_cat` and of `pause` is the same `{"status":true}`, and only the mode tells them apart. A mode added later whose 4.5.4 code calls `report(keyword="status", ..)` with a bool is added to the list in `http/sab/reply.rs`; a one-member answer that is not a bool needs nothing.
- **An empty element in a recording says nothing of its children** in the replay's XML comparator, as an empty list does in its JSON one. `queue_empty_xml` was recorded with no job in the queue, so its `<slots></slots>` is matched by a queue that has jobs. What a recording does have in an element is held to it.
- **`fullstatus_xml` replays with no deviation row.** Its session had folders in its incomplete folder that no job owned, and `folders` lists them as `<item>`s. The work directories that no job has are listed there now ([the orphans](#the-orphans)), and the two replays leave some for it to list.
- **A Python tuple is a list.** 4.5.4 writes a tuple as its items with the key repeated and no wrapper. JSON has no tuple, and no answer that this build gives is one.
- **A failure of the writer is the 500 of JSON.** `xml::from_json` fails only on a document that is not JSON, or that nests deeper than 128, which the types of these answers do not. Then `formatted` answers `{"status":false,"error":"internal error"}` with status 500, as `SabAnswer::json` does for a value it cannot write.

### Tests

| File | What it proves |
| --- | --- |
| `tests/sab_xml.rs` | The writer on documents: 24 whose bytes are those that 4.5.4's own code writes (`tests/xml-oracle.py` runs `XmlOutputFactory` and makes them again), the order of the members, white space, 10,000 items, the root of every kind of document, the escapes and every control character, every kind of key, floats and the largest integers, what is not JSON and a document 100,000 deep. Then the answer: the status, the headers and the type, an answer nobody asked in XML left as it is, a refusal left as it is, the 500, the three `<status>` modes against the others, and the mapping's own answers (`version`, `auth`, `get_config`, `get_cats`, `fullstatus`, the errors) each the XML of its JSON, a secret in XML exactly when it is in JSON, and a settings file with `<`, `&` and `]]>` in its names |
| `tests/support/xml.rs` | The reader the tests use, written from `api.py` and the XML 1.0 grammar and not from the writer: it parses as a client does, refuses a name or a character the grammar forbids, and says whether a document is the XML of a JSON value. `sab_xml.rs` checks that it refuses what is wrong |
| `tests/sab_answers.rs`, `sab_access.rs`, `sab_add.rs` | `output=xml` on the five modes of M2 is the XML of the JSON, a refusal is plain text for any output, `fullstatus` and `queue` with `output=xml` are measured like the others, and an add with `output=xml` is planned as any add |
| `tests/sab_conformance.rs`, `sab_conformance_m3.rs` | `version_xml`, `get_cats_xml`, `error_xml`, `addfile_xml`, `queue_empty_xml`, `queue_xml_withjobs` and `history_xml` match their recordings through the mapping with no row, and `err_wrong_key_xml` is the recorded 403 |
| `tests/shape.rs` | The comparator: an element that is empty in a recording says nothing of its children, and one that has children has them |
| `fusenet-cli`: `serve_xml.rs` | The binary: the bytes and headers of `version` on the three paths and in a form body, the recorded `error_xml`, the refusals, the modes that read the store each the XML of their JSON, the three modes of `<status>` and the others with a job to act on, a server, a category and a job named with `<`, `&`, `"` and `]]>`, and the 138 requests of every replay, asked in JSON and in XML (three times for a read, and for each action on jobs made for it in an empty queue) with the XML the XML of the JSON |
| `fusenet-cli`: `sab_conformance.rs` | The same seven recordings through the running binary, with the same file |

## get_config in full and set_config_default

`get_config` answers every key of `misc`, `logging` and the eight notification sections that SABnzbd 4.5.4 has, each with the JSON type of the recording `fixtures/sabnzbd-api/get_config_full.body`. `set_config_default` puts a keyword back to its default, and may reset only what `set_config` may write ([the allowlist](sabnzbd-tier2.md#set_config-and-del_config)).

```mermaid
flowchart LR
  rec["get_config_full.body<br/>(4.5.4's own answer)"] -->|"scripts/sab-config-table.py"| table["http/sab/config_table.rs<br/>SECTIONS, enum Setting"]
  table --> build["config.rs sections():<br/>a Const as recorded,<br/>a Setting from the facts"]
  facts["Settings and Facts<br/>of the request"] --> build
  build --> answer["get_config, and the answer<br/>of every set_config"]
```

### Where each key comes from

The recording has 305 keys in ten sections. `categories` and `servers` are built from the settings as before, and `rss` and `sorters`, which 4.5.4 has only when something is in them, are never there. 285 keys have no setting behind them and are constants of the table: the notification sections (`ncenter`, `acenter`, `ntfosd`, `prowl`, `pushover`, `pushbullet`, `apprise`, `nscript`), `logging`, the e-mail, RSS, quota and schedule keys, the tuning of the downloader, the HTTPS keys, and the rest. Each has the type and the value of the recording. These 20 follow the settings, and `default_pp`, which 4.5.4 does not have, follows `[downloads] default_pp` and ends `misc`.

| Key | Where it comes from | As |
| --- | --- | --- |
| `host`, `port` | `[web] listen`, or the default `0.0.0.0:7272` | text; `port` is a string, as in the recording |
| `url_base` | `[web] url_base` | text |
| `api_key`, `nzb_key` | the keys of the snapshot the request was judged by | text; the full key only |
| `password` | whether a UI password is set, wherever its hash is kept | `**********` or the empty text; the full key only; the hash is never in an answer |
| `download_dir`, `complete_dir` | `work_dir` and `[downloads] complete_dir`, resolved to absolute paths | text |
| `dirscan_dir` | `[downloads] watch_dir`, as the file writes it | text, empty for none |
| `script_dir` | `[downloads] scripts_dir`, as the file writes it | text, empty for none |
| `admin_dir`, `log_dir` | the data directory, and `<data directory>/logs` | text |
| `permissions` | `[downloads] permissions` | octal digits, `775`; empty for none |
| `bandwidth_max`, `download_free` | `[downloads] bandwidth_max` and `download_free` | whole bytes in text, empty for none |
| `bandwidth_perc` | `rate_limit` as a share of `bandwidth_max`, from 1 to 100, or 100 with no limit or no maximum (what `speedlimit` of `queue` says) | int |
| `no_dupes` | `[downloads] no_dupes` | 0 to 4 |
| `history_retention_option`, `history_retention_number` | `[downloads] history_retention` | `all`, `days-delete` or `number-delete`, and the count |
| `host_whitelist` | `[web] allowed_hosts`, as `HostPattern` writes them | list of text |
| `default_pp` | `[downloads] default_pp` | int |

`history_retention` is the empty text, as it was: 4.5.4 keeps the kind and the count apart now, and the one text is the old key.

### Decisions the plan left open

- **A table that a script writes.** `scripts/sab-config-table.py` reads the recording and writes `config_table.rs`: the sections and keys in 4.5.4's order, a `Const` for each key with no setting, and `enum Setting` for the 20 that have one (plus `default_pp`). It runs under `python3 -I`, formats its output with `rustfmt`, and with `--check` says whether the file is what it writes. Fixtures stay out of release artifacts, so the table ships and the recording does not.
- **A setting is an enum, so the compiler keeps the table and the mapping together.** To take a key from the constants to a setting, add it to `SETTINGS` in the script, rerun it, and write the arm of `Setting::value` that the compiler asks for. A key can neither be in the table with no value nor have a value that the table never asks for. The setting of a later lane (a script timeout, say) is added the same way.
- **A constant is the recording's, even where that is the capture session's.** The recording is 4.5.4's own answer for an install where the feature is empty, so the notification sections keep their defaults: `ntfosd_enable` is 1 there, though fusenet sends no notification of any kind. `max_log_size` (5 MiB) and `log_backups` (5) are 4.5.4's, not fusenet's log, which moves a file of 10 MiB or more aside, when the server starts and while it runs, and keeps one. No key was given a setting that has none.
- **`host` and `port` are the file's, not the bound socket's.** 4.5.4 shows what is configured and applies it at the next start, and so does this. A `--listen` that differs from the file, or a `listen` edited since the start, shows the file's. `dirscan_dir` and `script_dir` are as the file writes them, `~` and all, where `download_dir` and `complete_dir` are the folders the server resolved.
- **Below the full key, three keys are not there.** `api_key`, `nzb_key` and `password` are absent for the NZB key, the feed key and no key, as a server's password is. The fields that hold a token of a notification service are the empty text for every credential, because this server has no such service to hold a secret for.
- **The replay's comparison cannot hold this alone.** It compares type trees, and a number is a number whether it is an int or a float, so `req_completion_rate` as `100` would pass. `sab_config_full.rs` reads the recording itself. The three `get_config*` rows of `sab-deviations.toml` stay subsets, and what they hold back is a news server's fields (`timeout`, `ssl_verify`, `ssl_ciphers`, `required`, `optional`, `retention`, `expire_date`, `quota`, `usage_at_start`, `notes`) and the key `default_pp`; that test pins that list. A list that has an item in the recording needs one in the replay's scenario, so the scenarios give the host whitelist its one name, `box1`.

### set_config_default

4.5.4 resets each `keyword` that exists in `misc` to its default, skips the others without a word, and answers `{"status":true}`. Here each keyword of the request, read as it was sent, is one of three kinds.

```mermaid
flowchart TD
  req["mode=set_config_default<br/>keyword=a&keyword=b ..."] --> each{"each keyword,<br/>matched exactly"}
  each -->|"one set_config may write"| reset["reset: its key leaves [downloads]"]
  each -->|"a Setting of this server<br/>that it may not"| refuse["not allowed:<br/>the whole request, nothing written"]
  each -->|"anything else"| skip["taken, nothing to do"]
  reset --> writer["one edit on the config writer,<br/>checked by Settings::parse"]
  writer --> done["{status: true}"]
  skip --> done
```

| Kind | Keywords | What happens |
| --- | --- | --- |
| On the allowlist | `no_dupes`, `history_retention`, `history_retention_option`, `history_retention_number`, `download_free`, `bandwidth_max`, `default_pp` | The key leaves `[downloads]`, with the comment above it and the one after its value, so the setting is what a file that does not say has: `no_dupes` off, history kept for ever, no limit, `default_pp` 3. The three names of the retention are one key |
| A setting of this server that the allowlist refuses | `host`, `port`, `url_base`, `api_key`, `nzb_key`, `password`, `download_dir`, `complete_dir`, `dirscan_dir`, `script_dir`, `admin_dir`, `log_dir`, `permissions`, `host_whitelist`, `bandwidth_perc` | `{"status":false,"error":"not allowed"}`. A reset is a write, and the allowlist is the only list of what the API may write |
| Any other | A key of 4.5.4's 158 that this server has no setting for (`quota_size`, `ncenter_enable`), one that 4.5.4 does not have (`enable_tv_sorting` of the recording), a fusenet name (`watch_dir`, `local_roots`), another case (`No_Dupes`), a name with a comma or a space, an empty one, none | `{"status":true}`, and nothing is written: there is no setting that could differ from its default |

- **A repeated `keyword` is a list, a comma is not a separator.** CherryPy hands 4.5.4 a list for `keyword=a&keyword=b` and a text for `keyword=a,b`, which names nothing. `SabParams::all` gives every value as it was sent.
- **All the keywords are read first.** One of the second kind refuses the request, and none of the others in it is reset. The refusal says nothing of what the request gave.
- **One write for the request.** The resets are one `ConfigChange::Reset` on the config writer, so they land together or not at all. When none of the keys is in the file the text does not change, and the writer replaces nothing.
- **A key leaves with the comment lines directly above it.** `toml_edit` ties them to the key, and a comment that describes a setting that is gone is worse than none. Every other line stays, byte for byte, and an inline table loses the space before its `}` where a key left it (`{ a = 1, b = 2 }` without `b` is `{ a = 1}`). A comment above the first key of a file goes with that key.
- **`section`, `value` and `name` mean nothing to it**, as in 4.5.4, where `set_config_default` is for `misc` only. `section=categories&keyword=tv` is the third kind.
- **Only the full key may ask**, as for the other writes of the config (level 3 in 4.5.4). A `value` that a client adds is blanked in the log: the request line carries `mode=set_config`, which `redact.rs` reads as a write, so `value` is a name there. The `keyword` is not a secret, and stays.
- **`config_lock` is the constant 0.** 4.5.4 answers a write to a locked configuration with a message. This server has no lock.

### Tests

| File | What it proves |
| --- | --- |
| `tests/sab_config_full.rs` | Every key of the recording, in its order, with its type (int, float, bool, text and list told apart); the recorded value of every key with no setting; each key with a setting follows several `Settings` texts, and a test fails when one has no case; the only differences from the whole recording are the news servers' fields and `default_pp`; a section and a keyword still filter; a credential below the full key sees the answer without the three keys and the servers' passwords |
| `fusenet-cli`: `serve_config_full.rs` | The same on a real `fusenet serve`: the types, the values of a real file, a UI password set by `fusenet auth` as the mask with its hash in no answer, and the 403 of every other key |
| `tests/sab_set_config.rs` | `set_config_default` at the mapping: each keyword takes its own key out of a commented file, a repeated keyword is a list, a comma is part of a name, the refused settings, one refusal refusing the rest, every other keyword taken with no change, `section`, `value` and `name` ignored, the full key only, no value in an answer |
| `tests/config_edit.rs` | `ConfigChange::Reset` on commented, dotted and inline `[downloads]`, a key that is not there, twice, in any order, the retention, and a real file through the config writer that is not written when nothing is left to take out |
| `fusenet-cli`: `serve_config_default.rs` | The binary on a commented file: each setting back to what `get_config` says of a file that does not say, the file losing only its lines, a refused keyword leaving it byte for byte, other keywords taken, the NZB and feed keys refused, a reset live for the next add and still there after a restart, no value or key in an answer or the log |
| `src/redact.rs` | The `value` of a `set_config_default` line is blanked and its `keyword` is not |
| `tests/sab_conformance.rs` (this crate) | Every recording is in exactly one of the `REPLAYED*` lists or in `NOT_YET`, and `REPLAYED_M11` is the twelve recordings M11 owns, with `NOT_YET` empty |
| `fusenet-cli`: `sab_conformance_m11.rs` | `set_config_default` replays against the running binary with no row in the deviations file. The later parts add the others, and all twelve replay with none |

### Replaying the recordings

`tests/support/replay.rs` has `REPLAYED_M11`, the twelve Tier 3 recordings, and `NOT_YET`, which is empty. A recording that a later change of the plan adds to M11 waits in `NOT_YET` until its mode is built, then moves to `REPLAYED_M11` and gets its state in the loop of `fusenet-cli/tests/sab_conformance_m11.rs` (a job, a file, a setting, a folder), as `sab_conformance.rs` does for M9's. The server and the request writer are in `fusenet-cli/tests/conformance/mod.rs`. A recording that needs a process of its own, as `shutdown` does, is asked of a second server that the test starts, and its answer is added to the map before `judge_m11`. A name in both lists, or in neither, fails `sab_conformance.rs` of this crate, and so does a name left in `NOT_YET`.

The recordings that change the key (`config_set_apikey_refused`, `config_set_apikey_rotates` and `old_key_after_rotation`, in `ROTATION` of that file) are asked last and in that order. The replay swaps the recorded full key for the one the server started with, so the old key after the rotation is refused, and no recording asked before the rotation is affected by it.

## Keys, server tests, backups and the modes that answer empty

These are the modes of level 3 that change or reach something outside the queue, and the modes of non-goal features. Each is the full key's, as every mode that is not an add (`required_access`). The NZB key, the feed key, a wrong key and no key are told `403 API Key Incorrect` or `API Key Required` before any of these reads a parameter.

| Request | Answer (JSON) | What it does |
| --- | --- | --- |
| `config&name=set_apikey` | `{"apikey":"<32 hex>"}` | Makes a new full key, stores it where the old one was written, applies it, ends every session. [Rotating a key](#rotating-a-key) |
| `config&name=set_nzbkey` | `{"nzbkey":"<32 hex>"}` | The same for the NZB key |
| `config&name=test_server` | `{"value":{"result":<bool>,"message":<text>}}` | Connects to one news server, logs in, says goodbye. [Testing a server](#testing-a-server) |
| `config&name=create_backup` | `{"value":{"result":true,"message":"<path>"}}`, or `{"value":{"result":false,"message":false}}` | Makes a directory of the database and the settings. [A backup](#a-backup) |
| `config&name=regenerate_certs` | `{"value":false}` | Nothing. The server has no certificate of its own until M12, so there is none to regenerate, which is what 4.5.4 says when it did not |
| `rss_now`, `reset_quota` | `{"status":true}` | Nothing. There is no RSS feed to run and no quota to reset |
| `gc_stats` | `{"value":[]}` | Nothing. 4.5.4 lists the `TryList` objects the garbage collector holds, which a build that is not Python has none of |
| `eval_sort` | `{"status":false,"error":"not implemented"}` | Nothing, for every input. [Decisions](#decisions-of-this-part) |
| `test_email`, `test_prowl`, `test_pushover`, `test_pushbullet`, `test_nscript` | `{"status":false,"error":"Cannot send, missing required data"}` | Nothing. No request carries data that fusenet could send |
| `test_windows` | `{"status":false,"error":"Failed to send Windows notification"}` | Nothing |
| `test_notif` | `{"status":false,"error":"Failed to send macOS notification"}` | Nothing |
| `test_osd` | `{"status":false,"error":"Not available"}` | Nothing |
| `test_apprise` | `{"status":false,"error":"Failed to send one or more Apprise Notifications"}` | Nothing |
| `qstatus` | `{"status":false,"error":"not implemented"}` | It is no mode of 4.5.4, so it falls through to the answer for a mode that does not exist |

`config&name=purge_log_files` is not here and stays `not implemented` until the lane that builds the log modes. A `name` belongs to its mode: `mode=config&name=rss_now` is `not implemented`, and so are `mode=regenerate_certs`, `mode=test_server` and `mode=RSS_NOW`.

### The inert modes

The inert modes are rows of one table, `TABLE` in `http/sab/inert.rs`, with the mode, the name that has to go with it (empty for any) and the answer. Adding one is adding a row. The texts are 4.5.4's, read from `api.py`, `notifier.py` and `emailer.py` and run: the notifier functions of the installed 4.5.4 were called on this Linux host, once with a desktop session and once without.

| Mode | Why 4.5.4 answers it |
| --- | --- |
| `test_email`, `test_prowl`, `test_pushover`, `test_pushbullet`, `test_nscript` | The function finds no server, key or script in the request and returns `T("Cannot send, missing required data")`. `test_email` reaches `send_email` with `email_to` unset and says the same |
| `test_windows` | `send_windows` tests `_HAVE_WINDOWS_TOASTER`, which `notifier.py` defines only when `sabnzbd.WINDOWS`. On Linux the `NameError` is caught by the function's own `except Exception` and the answer is `Failed to send Windows notification`. A build for Windows answers `{"status":true}` |
| `test_notif` | `sabnzbd.MACOSTRAY` is `None` off macOS, calling it fails, and the function says `Failed to send macOS notification` |
| `test_osd` | `Not available` when `notify2` is missing or `DISPLAY` is unset, which is a server with no desktop. With a desktop and a notification daemon it shows a notification and answers `{"status":true}`. Which host 4.5.4 ran on is a guess, and this server is the one with no desktop |
| `test_apprise` | With no `apprise_urls` the Apprise object has no service, `notify` returns false, and the text is `Failed to send one or more Apprise Notifications`. With the `apprise` module 1.9.3 that the installed 4.5.4 uses |
| `rss_now`, `reset_quota` | `report()`: a status and nothing else |
| `gc_stats` | `report(data=[...])` with the objects it found, which is none |

A request that carries a server, a token, a URL or a script gets the same answer as one that carries nothing, and the server connects to nothing and runs nothing: `serve_inert.rs` gives `test_email` a listener, `test_apprise` a URL to it and `test_nscript` a script that writes a file, and sees no connection and no file. 4.5.4 would try each of them, and for `test_prowl` and the others would answer the text of the failure it met. This build never tries, so it never has a failure to word, and the one text that says nothing was sent is the nearest honest one.

### Rotating a key

```mermaid
flowchart TD
  req["config&name=set_apikey<br/>the full key"] --> plan["sab::plan: Need::RotateKey"]
  plan --> writer["ConfigWriter::rotate_key<br/>on the writer's thread"]
  writer --> gen["generate_key: 128 bits"]
  gen --> store["ConfigFile::store_secrets<br/>where the old key was written"]
  store -->|"FromEnv, FromFile"| pinned["KeyPinned: the key is set by an<br/>environment variable or a file"]
  store -->|"written"| read["web_secret: read the key back"]
  read -->|"another source wins"| shadow["Shadowed: not the key in use"]
  read -->|"the new key"| apply["Live::apply: snapshot, redactor,<br/>Applied { keys }"]
  apply --> follow["follow_up: end every session,<br/>resync_apps"]
  follow --> answer["{apikey: new}"]
```

The key is made by `generate_key` (128 bits from the system's random source, 32 lowercase hex characters), as `fusenet auth rotate-key` makes it. `ConfigFile::store_secrets` writes it where its source lets it go: replaced in `config.toml` when the file has it there, in `secrets.toml` when the key lives there or its `_env` or `_file` gives nothing, and refused when that variable or file holds a value. `Live::apply` swaps the snapshot and gives the redactor the new value before the writer answers, so a request with the old key is refused at once and no line logged afterwards can show the new one. `credentials_changed` ends every session.

What an answer promises:

- The key in the answer opens the API at the moment the writer made it. The key is read back from the file the writer applied, on the writer's own thread, and compared with the one made. If a source that outranks where the key went would hide it, the answer is an error and not a key that opens nothing.
- A key that an environment variable or a file holds is `{"status":false,"error":"the key is set by an environment variable or a file, so it was not changed"}`, and nothing changes: the file is as it was, the sessions stay, the old key opens. The log has the writer's words (`` `api_key` comes from the environment variable X; change it there ``), which name the variable and never the key.
- A key that `secrets.toml` holds for a variable that is not set is rotated there. Until this lane `ConfigFile::route` asked `web_secret`, which also reads `secrets.toml`, and refused every such key for a variable that was not set, so `fusenet auth rotate-key` had the same fault. `given_by_source` asks the variable or the file alone.
- Thirty rotations at once run one after the other on the writer's thread. Each answers the key it made, which was the live key from its apply until the next rotation's. The requests of a burst are checked against the key the server has when each arrives, so those that arrive after the first rotation is applied carry a key that no longer opens and are told 403. Of the answers that were given, exactly one key opens the API in the end, and it is the one in the file (`serve_keys.rs` and `key_rotation.rs`).
- A failure of the store while the sessions end is a 500, not a key. The key has changed by then, and the sessions that should have ended may not have, which is worth an error. The file and the log have what is needed to go on, and the next rotation makes another key.
- Any other failure of the write is `the settings file could not be written`, as for `set_config`.

### The seam for app re-sync

HP15 says a change of the full or the feed key re-syncs every app. M10 builds that ([connecting apps](connect-apps.md)), in the place this lane left for it. `Applied` now has `keys: KeysChanged { full, nzb, feed }`, computed by `KeysChanged::between` over the keys of the snapshot before and after an apply, so each change is said by exactly one apply. `Applied` has `apps` besides, true when anything an app is synced from changed, the keys among them. `ConfigWriter::follow_up` calls `resync_apps` when it is set, after the settings are live and the sessions are ended, which signals the syncer, which pushes the new full key to each app's download client and the new feed key to its indexers by the same diff the 6-hour sync makes. The NZB key changes nothing there, since no app holds it.

Every way a key can change passes through `Live::apply`, so this one place sees them all: the config API, a reload after `fusenet auth rotate-key`, an edit by hand and a reload, and the UI. `prowlarr_api_key` is not a key of the three, since no app is ever given it, so its change ends sessions and says nothing to the seam. A key that changed while the server was stopped is not seen by an apply, because nothing is applied at the start. The syncer's first sweep, 20 seconds after the start, finds it: an app's key is a digest in `app_remote`, and a different one is an update.

### Testing a server

`test_server` reads `host`, `port`, `username`, `password`, `connections`, `ssl`, `timeout` and `server` in the order of `test_nntp_server_dict`, and every outcome has the text 4.5.4 gives it. `ssl_verify` and `ssl_ciphers` are read by nobody: the check always verifies the certificate against the platform's roots.

| What | Answer message |
| --- | --- |
| No host | `The hostname is not set.` |
| No connections, or 0 | `There are no connections set. Please set at least one connection.` |
| A port outside 1 to 65535 | `Server address "<host>:<port>" is not valid.` |
| A password of stars and no server of that name in the settings | `Password masked in ******, please re-enter` |
| Logged in | `Connection Successful!` (`result` true) |
| Login refused | `Authentication failed, check username/password.` |
| The request has no login and the server wants one | `Server requires username and password.` |
| No room on the server | `Too many connections, please pause downloading or try again later` |
| Time out | `Timed out` with `ssl` or on port 119, else `Timed out: Try enabling SSL or connecting on a different port.` |
| TLS handshake fails | `Unknown SSL protocol: Try disabling SSL or connecting on a different port.` |
| Certificate refused | `The server's certificate could not be verified.` (fusenet's own) |
| Nothing to connect to | `Could not connect to <host> on port <port>.` |
| The name has no address | `Server address "<host>:<port>" is not valid.` |
| The server said something that is neither | `Could not determine connection result.` |
| Not a public address and not a server of the settings | `Server address "<host>:<port>" is not a public address and not a news server of the settings, so it was not tested.` (fusenet's own) |
| Two tests are running | `Two server tests are running already, try again in a moment.` (fusenet's own) |

```mermaid
flowchart TD
  req["test_server"] --> parse["read the request: host, connections, port, timeout, password"]
  parse -->|"a text of 4.5.4"| told["answer at once"]
  parse --> place{"a place of the two?"}
  place -->|"no"| busy["Busy"]
  place -->|"yes"| conf{"host and port are a<br/>[[server]] of the settings?"}
  conf -->|"yes"| engine["fusenet::check_server"]
  conf -->|"no"| judge["resolve; every address public?"]
  judge -->|"no address"| noaddr["NoAddress"]
  judge -->|"one is not public"| notpub["NotPublic: nothing connected"]
  judge -->|"all public"| engine
  engine --> outcome["Outcome::of the failure's kind"]
```

The rules that keep it from being a way to reach what the server can reach and the caller cannot (HP12):

- **A server of the settings is the operator's own.** A host and port that equal a `[[server]]`, enabled or not, in any case and with or without a final dot, are tested as they are. That is how the news server of a test, or a server the operator is about to enable, is tested.
- **Anything else must be public.** The host is resolved by the system's resolver, which reads `2130706433` and `0x7f.1` as the addresses they are, and every address it has goes through `outbound::classify`. A name with one private address among public ones is refused whole, since the engine chooses among the addresses itself and could choose that one. A brackets form (`[::1]`) is read as the address. Nothing is connected to a refused target, and the answer is at once and never says what the name resolved to.
- **One connection.** The engine's `check_server` connects, logs in and says goodbye. 4.5.4 tries ports 80, 119 and 563 to guess what a failed connection was meant to be, and this does not: a refused connection says `Could not connect to <host> on port <port>.` and nothing else.
- **At most 15 seconds, 5 by default.** `timeout` is taken as seconds up to 15, and 0, a negative number and anything that is not a whole number are the default. The limit covers the lookup, the connection, the handshake and the login, as one `tokio::time::timeout`, and the connect, handshake and read timeouts of the engine are the same number.
- **At most two at once.** A semaphore of two places in `AppState`. A third test is `Busy` at once, and takes nothing.
- **A masked password** (`*` and nothing else) is the stored password of the server that `server` names, as in 4.5.4, read from the snapshot that the request was judged by (`Snapshot::kept`), from wherever its source puts it. It is that password only when `host`, `port` and `ssl` are the server's own (4.5.4 does not check); at any other address the answer is 4.5.4's `Password masked in ******, please re-enter` and nothing is connected to, so the full key cannot send a stored password to a host of its own, and a server that lets anyone in is not reported as a success for a password that was never tried. Neither it nor a password the request gave is in an answer, a log line or a warning: the answer's texts name the host and port the caller wrote and nothing the server found or was told.

Where this differs from 4.5.4:

- With no login to send, 4.5.4 asks for an article nobody posted with `ARTICLE` to find out whether the server wants one, and the engine's check asks with `STAT`, which brings no body.
- A name that resolves is resolved again by the engine when it connects, so a name whose answer changes between the two lookups is the limit of the check. The full key reaches private addresses through `addurl` anyway (HP12), so what this closes is a new way to learn which ports listen, and what is left is a name that changes its answer within a second.
- `ssl_verify` and `ssl_ciphers` are ignored, and a server of the settings with its own `ca_file` is tested against the platform's roots, since the request has no field for it.

### A backup

`create_backup` makes one directory under `<data_dir>/backups/`, named `fusenet-<version>-<YYYY.MM.DD_HH.MM.SS>` in UTC (4.5.4 uses local time, and the server has no time zone database). A second backup in the same second is `...-1`, a third `...-2`.

```text
backups/                        0700
  fusenet-0.1.0-2027.01.15_08.00.00/   0700
    fusenet.db                  0600  VACUUM INTO a file made empty, through a reader
    nzb/<content>.nzb           0600  one per distinct queued input in a private directory
    secrets.toml                0600  when the data directory has one
    config.toml                 0600  written last
```

- **The directory name is made by `mkdir`**, so a name that is taken is taken, and two backups at once can never write into one directory. Each new directory is closed to others (0700) before a file goes into it.
- **The database is copied as the migration's backup is**: `VACUUM INTO` a file that was created empty with mode 0600, so it is private from its first byte and is one transaction's view of the store. It runs on a reader connection and does not hold the writer up. `Store::copy_database` and the migration's `back_up` share `copy_into`.
- **The settings and the secrets are read and written again, not copied**, so a `config.toml` of mode 0644 gives a backup of 0600, and a symlinked one gives a file.
- **`config.toml` is last**, so a directory that has it finished. A backup that fails, on any file, removes its directory and answers `{"value":{"result":false,"message":false}}`, with the warning `the backup could not be made` in the log. A `backups/` that someone else made open is closed to 0700, and one that is unwritable for its owner is written by its owner after the chmod; a data directory that cannot be written, or a file where `backups/` goes, fails.
- **The message is the absolute path of the directory.** A request cannot choose where a backup goes: 4.5.4 uses `backup_dir` or the complete folder, and no parameter of this one is read.
- **Queued inputs follow the snapshot.** Fusenet checks the saved database and verifies each queued NZB against the content ID in that copy. See [Restore a backup](../../../docs/library-and-automation.md#restore-a-backup).
- **A backup holds every secret there is**, the keys, the password hash and the news server passwords. The modes are the protection, and neither the answer nor the log holds any of them (the answer is a path).

### Decisions of this part

- **`test_windows` is a failure, not `true`.** The kickoff of this lane expected `{"status":true}` because the function returns nothing on Linux. Running it says otherwise: `_HAVE_WINDOWS_TOASTER` is undefined off Windows and the `NameError` is caught. The answer is the one 4.5.4 gives on Linux.
- **`eval_sort` is `not implemented` for every input.** 4.5.4 evaluates the sort string it is given against the job name and answers `{"result":"<path>"}` when it has both, and says `not implemented` only when it lacks either. Sorters are a non-goal, so a preview of a sort that is never applied would be a promise nothing keeps. The recording has no job name, so it matches either way, and a request that has both differs from 4.5.4 on purpose.
- **A `test_*` request with data is answered as one without.** 4.5.4 would try to send, and answer a failure's text when it could not. This server never tries, so it has no failure to word.
- **The rotation answers an error, not a key, when the sessions cannot end.** The key has changed by then, but a session that should be dead is not, which is worth knowing more than the key.
- **`regenerate_certs` is `{"value":false}`** until built-in HTTPS (M12) gives the server a certificate. 4.5.4 answers it when the certificate is not the default one, and the server has none.
- **The three outcomes of `test_server` that are fusenet's own words** (a certificate that is refused, an address that is not public, two tests running) are not 4.5.4's texts. 4.5.4 gives the first the text of the socket error, and has no check of the others.
- **Guess.** Which Linux build 4.5.4 ran on decides two texts. `test_osd` is `Not available` for a host with no desktop and success for one with a notification daemon, and `test_apprise` is the text of the module that the installed 4.5.4 has. The recordings of this lane do not have either mode.

### Tests

| File | What it proves |
| --- | --- |
| `tests/sab_inert.rs` | Every inert mode answers to the byte, in JSON and XML, for the full key alone; a request with data and `eval_sort` of every shape answer the same; a mode is matched exactly and a name belongs to its mode |
| `tests/sab_keys.rs` | `set_apikey`, `set_nzbkey` and `create_backup` are the full key's, the refusal of the recording `config_set_apikey_refused`, no mode for the feed key, the answers `{"apikey":..}` and `{"nzbkey":..}` and their XML, and the words of a key that cannot be rotated |
| `tests/sab_test_server.rs` | What `test_server` reads and says before the network: the order of the checks, the ports, the masked password against the servers of the settings, the time (5, up to 15), and every outcome's text, with no password and no login in any of them |
| `tests/key_rotation.rs` | The config writer: the new key replaces the old where it was written and is live and registered with the redactor when the writer answers, every session ends, a key from an `_env` or a `_file` is refused with nothing changed, one from an unset variable is rotated in `secrets.toml`, a restart reads the new key, thirty rotations at once leave one working key which is the file's, and `Applied::keys` says each change once and says nothing for the password or the Prowlarr key |
| `tests/backup.rs` | The files and modes of a backup, the database copy opening with the store and holding the jobs, also while the store is written, two in one second, symlinked and open sources, and every failure leaving nothing behind |
| `src/settings.rs`, `src/backup.rs`, `src/redact.rs` | `KeysChanged`; the stamp of a backup name; every parameter of a notification service blanked in a `mode=test_*` line and in no other |
| `fusenet-cli`: `serve_inert.rs` | The bytes and headers on the wire in JSON and XML, a form body and the other paths, the 403s, a listener that sees no connection, a script that does not run, a settings file that does not change, and no token of a `test_*` request in the log |
| `fusenet-cli`: `serve_keys.rs` | The refusals with the file untouched, the answers that open the API and refuse the old key, comments and mode kept, `get_config` showing the new key, XML, a restart, the Prowlarr key, `fusenet auth` after a rotation, sessions ended by either key, a key from a variable and from a file, one in `secrets.toml`, no key in the log at trace level, and thirty at once |
| `fusenet-cli`: `serve_test_server.rs` | A configured server against a real NNTP server: success, wrong login, a masked password, a login refused, too many connections, a hang-up, TLS on a plain port, an untrusted certificate, a closed port, a stalled greeting (1 second, 5 by default, 15 at most), a third test refused at once, thirty-six hosts that are loopback, private, link-local, documentation, multicast or embedded IPv4 refused with listeners that see no connection and answers that say no address, no password in an answer or the log |
| `fusenet-cli`: `serve_backup.rs` | The directory, its files and modes, the database copy opening with the store, XML, the refusals, a request that cannot choose the place, six at once, a read-only data directory answering false with nothing left, and no key in the answer or the log |
| `fusenet-cli`: `sab_conformance_m11.rs` | The seven recordings replay against the binary with no row in the deviations file |
| `fusenet-config`: `tests/writer.rs` | A key that `secrets.toml` holds for an unset variable or a missing file is replaced there, and a source that gives a value still refuses |

## The bulk deletes, the orphans and the modes that act on work in progress

These are the modes of 4.5.4 that act on the queue and the history as a whole, on the folders the engine keeps, and on work a job is in the middle of. Each is the full key's, as every mode that is not an add (`required_access`): the NZB key, the feed key, a wrong key and no key are told `403` before a parameter is read. A mode a fusenet feature backs works; the ones that cannot, because the feature is not there, say `not implemented` and why. The answers are built as JSON and `output=xml` writes them, none of them as `report(keyword="status", ..)`, so [the list of `<status>` modes](#output-as-xml) has none of them.

| Request | Answer (JSON) | What it does |
| --- | --- | --- |
| `queue` `delete` `value=all` (`search`, `del_files`) | `{"status":<any>,"nzo_ids":[...]}` | `purge`: every job the queue lists that has `search` in its name, through `Dispatcher::delete_queued`. [Decisions](#decisions-of-the-bulk-deletes-the-orphans-and-the-work-modes) |
| `history` `delete` `value=all`, `failed` or `completed` (`search`, `archive`, `del_files`) | `{"status":true}` | [The bulk deletes](#the-bulk-deletes) |
| `status` `delete_orphan` `value` | `{"status":true}`; `item does not exist` with no `value` | Discards the work directory that `value` is the id of, when it is an orphan's. [The orphans](#the-orphans) |
| `status` `delete_all_orphan` | `{"status":true}` | Discards every orphan, 25 to a command |
| `status` `add_orphan` `value` | `{"status":true}`; `item does not exist` | Makes a job of the NZB in the orphan's directory, which the engine resumes |
| `status` `add_all_orphan` | `{"status":true}` | The same for every orphan that has an NZB |
| `fullstatus`, `status` | `folders`: the orphans, at most 1,000 | The names are the ids of the work directories |
| `status` `unblock_server` (any `value`) | `{"status":true}` | A queue held for the servers is probed at once. [Here](#unblock_server-and-disconnect) |
| `disconnect` | `{"status":true}` | Nothing: the engine keeps no connection idle |
| `watched_now` | `{"status":true}` | The watcher looks at the folder now, by the rule that a file is taken once it has been unchanged for a second. [Here](#watched_now) |
| `cancel_pp` `value` (a list) | `{"status":true,"nzo_ids":[cancelled]}`; `item does not exist`; `not implemented` | Stops a job the engine verifies, repairs or unpacks, which fails `cancelled` with its files kept. [Here](#cancel_pp) |
| `pause_pp`, `resume_pp` | `{"status":false,"error":"not implemented"}` | Nothing. [Why](#pause_pp-and-resume_pp) |
| `queue` `delete_nzf` `value` `value2` | `{"status":false,"error":"not implemented"}` for a job on the queue with a file named; `{"status":false,"nzf_ids":[]}` for the rest; `expects two parameters` | Nothing changes. [Here](#delete_nzf-and-move_nzf_bulk) |
| `move_nzf_bulk` `name` `value` `nzf_ids` (`size`) | The same two answers; `expects one parameter` | Nothing changes |

### The bulk deletes

`queue` `delete` with `value=all`, in any case and as the whole value, is `purge` (`value=all,a` is two ids that name nothing, as 4.5.4 reads a list after it has tested for `all`): every job the queue lists, which is not one the engine is verifying or unpacking, whose name has `search` in it, files kept unless `del_files` is set. 4.5.4 always takes the data, as its `purge` does; see [the decisions](#decisions-of-the-bulk-deletes-the-orphans-and-the-work-modes).

`history` `delete` with `value` `all`, `failed` or `completed` (`value.lower()` in 4.5.4, so any case, and the whole value) takes the finished rows of that outcome that have `search` in their name. `all` is the failed ones and then the completed ones. The answer is `{"status":true}`, whatever it took.

```mermaid
flowchart TD
  req["history delete, value=all|failed|completed"] --> kinds["for each outcome the word names: failed, then completed"]
  kinds --> page["read a page of 500 finished rows of that outcome, not archived, from the top"]
  page --> cmd["Dispatcher::delete_history(ids, archive or delete, del_files for failed only)"]
  cmd -->|"rows taken"| page
  cmd -->|"nothing taken"| next{"archive=0?"}
  next -->|"yes"| arch["the same for the archived rows, which remove_with_status takes too"]
  next -->|"no, failed, del_files"| clean["the work directories of the archived failed rows, a page at a time from an offset"]
  arch --> kinds
  clean --> kinds
```

- **Rows are read in pages of 500 and each page is one command.** The dispatcher's task takes a command at a time and looks at the queue between two, so a history of thousands of rows is never one long hold of it, one transaction, or one list in memory. What a page took has left the list (archived, or gone), so each page is read from the top and the loop ends on a page that took nothing. The test has 1,120 rows. The paging is `dispatch::bulk`, in the caller of the dispatcher, and the store's `history` read is the one the list uses.
- **Only finished rows are read**, so a job the engine is verifying, repairing or unpacking, which history lists beside them (4.5.4's `ppslots`), a job in its server step, and every job of the queue are never touched by the word. A row that finishes while the delete runs is taken if the pass for its outcome has not read past it, and left whole if it has.
- **`archive`** is read as 4.5.4 reads it, for the delete of ids and the bulk words alike: the default is the archive, which hides the row and keeps its target taken, and only the text `0` deletes, so a typo such as `archive=false` never deletes for good. With the archive only rows that are not archived are taken, as `archive_with_status` takes them (`UPDATE .. WHERE archive IS NULL`). With `archive=0` the archived rows of the word go too, as `remove_with_status` has no condition on the archive.
- **`del_files`** discards the work directory of every failed row the word names, as `get_failed_paths` reads the path of every failed row, archived or not: the rows it takes, and the failed rows that were archived before, which stay in the archive and lose their files (`Dispatcher::clean_failed`, over `Store::finished`). A work directory another job that is not finished has the NZB of is not discarded. A completed job's folder is never touched by a bulk word, whatever `del_files` says, as 4.5.4 passes it to the failed paths only.
- **`search`** is the history list's: the text anywhere in the name, in any ASCII case. 4.5.4's `convert_search` also reads `*` and spaces as wildcards and `^` and `$` as the ends of the name, which the list does not read either.

### The orphans

An orphan is a work directory the engine has (`Engine::leftovers`: a directory named for a job id that this engine does not run) and no row has: no job, in any stage, archived or not, holds its NZB (`Store::held_contents`, which asks about every directory in one read). The directory of a job that runs, waits, is held, is suspended or failed and can be retried is its row's, and so is the directory of a failed job whose row is in the archive. What is left is what a job deleted with its files kept, a job killed by a power loss and a run that died left. They are logged at start and listed by `fullstatus`, and are discarded or made jobs again only by the actions below, and never by the server of its own accord.

4.5.4's orphans are the folders of its download directory that no job has. Here the name of an orphan is the id of its work directory, 64 lowercase hexadecimal digits, and that is the only thing the actions read a `value` as. A value that is not an id (`../x`, `/etc`, `a/b`, upper case, an id with a slash after it, any other text) names no directory, and nothing is touched; no path is ever made of a request.

- **`fullstatus` `folders`** lists every orphan the engine has, at most 1,000 names, in the order of their ids. `fullstatus` asks the dispatcher for them, and `queue` does not, so a dashboard that polls the queue costs no look at the folder.
- **`delete_orphan`** discards the directory of the id when it is an orphan's, and answers `{"status":true}` for any value that is not empty, as 4.5.4's `report()` does after it removed what the path was: the state it says, that the orphan is not there, is true. With no value it is `item does not exist`.
- **`delete_all_orphan`** asks for the list and discards 25 at a command, and answers `{"status":true}`.
- **The discard is one command of the dispatcher**, which is also the only task that submits a job: it asks the engine for its directories, asks the store whether a row has each id that was asked for, and discards those that are orphans. A job cannot begin on a directory between the look and the discard, and the engine refuses a directory that a run holds (`DiscardError::Running`) or that another process holds the journal of (`InUse`). A directory the engine refuses is logged, left whole, and does not stop the rest. A job added between the store's look and the discard, with the same NZB, loses what the directory held and fetches it again, which is all that can be lost.
- **`add_orphan`** makes a job of the `job.nzb` in the orphan's directory (`Adder::stored`): named by the NZB's title, else `job-` and the first twelve digits of the id, in the category the NZB names, else the default one, in the folder the add path gives it, its source the path of the NZB. The bytes must be the ones the directory is named for (the engine resumes a directory only for the NZB it was made for), and the add is the add path's own, so the dispatcher is woken and the engine resumes: what the directory holds is not fetched again, which the binary's test measures from the news server's side. The add path's `no_dupes` judges it as any add, and since no row has the NZB's content (that is what makes it an orphan) only the job's name can match a job in the queue or one that completed: with `discard` the add is refused, which is `item does not exist` too, and the other policies add the job as they would add any. A name that is no orphan, an orphan with no NZB, or one whose NZB is not its own is `item does not exist`, and nothing is added. 4.5.4 says `true` for any value after doing nothing, and here `true` would be a lie.
- **`add_all_orphan`** does it for each orphan and passes over the ones that cannot be, and answers `{"status":true}`.

### unblock_server and disconnect

`unblock_server` is 4.5.4's reset of a news server that was blocked after repeated failures. Here a server is not blocked on its own: a job that fails every server is held, and the dispatcher probes the servers for the held queue at 30 s, 1, 2, 5 and 10 minutes, and then every 10. The ask makes the next pass probe at once and starts the delays again (the `probe_now` that a change of the servers sets too), and asks a server that refused the login, which the probes of the hold leave out; a probe already in flight is left to finish. The answer is `{"status":true}` for any `value` and whichever server it names, since the probe asks all of them. With no queue held for the servers it changes nothing and connects to nothing. A job held for another cause (a disk, a busy work directory, the user's pause) is not released by it.

`disconnect` is 4.5.4's close of every connection it keeps open, so that they open again. The engine opens its connections for a job, closes them when the job ends and keeps none idle between jobs, and has no way to drop those of a job that runs, which are the job's own. The answer is `{"status":true}` and nothing is done. This is the one mode here whose `true` changes nothing: the state it asks for, no connection kept idle, is the one there is always.

### watched_now

`watched_now` asks the watcher for a look now (`ScanNow`, which `AppState` holds and the watcher is given at its start). The answer is `{"status":true}` at once, as 4.5.4's, whose `scan()` is scheduled on its scanner's loop, and does not wait for the look; with no watched folder the look finds nothing to do and the answer is the same. Asking while a look is under way is one more look, however many times.

A look that is asked for is a look at once and another one second later, after which the polls go on from there. The rule that keeps a file that is being written from being added early is that a file is taken only once it has been unchanged for a whole window, now counted from when a look first saw the file at its size and time (`Tracker::poll(listing, now, window)`): the window is the poll interval for a poll (5 s) and one second for a look that was asked for, which is what 4.5.4 waits for before it takes a file (stable for one second, up to three tries). A look made a moment after a poll takes only what has been quiet for the second, and not what the poll saw a moment ago, and a file that changes starts the window again. The two looks go through the same intake as a poll (`Adder::watched`, the move to `added/`, the warning for a file that is no NZB), so a half-written file is never an NZB that was read. The old rule, the same stamp at two polls in a row, was a whole poll apart only while every look was a poll.

### cancel_pp

A job is in post-processing while the engine verifies, repairs or unpacks it, which is what the live board calls `Verifying`, `Repairing` and `Extracting` and what history lists it in, and while the server does its step with the files (`Moving`, and `Running` once there are scripts).

- **The engine's stages are stopped.** `JobControl::suspend` stops the job at its next checkpoint and keeps its work directory, "what they did is done again by the next run", which is what the dispatcher does to a job it suspends. The row is then ended as failed, kind `cancelled`, message `post-processing was cancelled`, with the work directory as its storage, so a retry resumes the directory. `JobControl::cancel`, which 4.5.4's name suggests, deletes the directory, and a job that is cancelled could not be retried. A job that ends another way while it is being stopped (it finished, or the engine failed it) is handled as any job that ended, and is answered as not in post-processing.
- **The server step is not.** It renames files in place, and stopping it would lose them, so a job in it is `not implemented`. The step with a script (the scripts lane) is that lane's.
- **The answer** is `{"status":true,"nzo_ids":[the jobs that were cancelled]}` when any was. 4.5.4's names the ids it was asked about, and its `cancel_pp` returns inside its loop, so it only looks at the first job of its post-processing queue; this asks about every id. When none was cancelled the answer is `item does not exist` (a job that is in the queue, in history, finished, or no job), or `not implemented` when one is in the server step.

No post-processing stage of a job in the test rigs lasts long enough to be caught from outside (a fixture's PAR2 verify and RAR unpack take milliseconds), so the binary's tests hold the answers for every job that is not in post-processing, and the cancel of a real one is a unit test (`dispatch/tests.rs`) that tells the live board a moment early that a slowly downloading job verifies: what follows is the engine's own suspend, the dispatcher's row, and the retry that resumes the directory. That test shows the mechanism; it does not show the engine catching a stage.

### pause_pp and resume_pp

4.5.4 holds finished downloads before post-processing while it is paused, and downloads go on. Verify, repair and unpack run inside the job the engine runs, so the one place a hold could stand is before the server's step, and the engine's one slot is held by that job until the step ends (post-processing that overlaps the next download is M13). A hold there would stop the queue, which is not what `pause_pp` asks for, and it would show a job as active that the engine has finished. Both are `{"status":false,"error":"not implemented"}`, and `resume_pp` too, since there is no pause for it to end. M13 is where this can be built: with the next job downloading while one is post-processed, a flag that the dispatcher reads before it starts a job's step is what 4.5.4 has.

### delete_nzf and move_nzf_bulk

The files of an NZB are not entries of the queue here. The engine runs one job and pipelines its files, the server keeps no per-file state, and the ids `get_files` gives the files are made from the NZB's digest and the file's position, which is the job's identity. Taking a file out or moving one is a change to the NZB, and so to the digest, to the job's id in the engine and to every id `get_files` has given. Neither mode is built for a job that exists with a file named.

- **A job on the queue and a file of it named** (any of the ids, the others may be none) is `{"status":false,"error":"not implemented"}`, and nothing changes: `get_files` and the queue slot are as they were, which the binary's tests read back.
- **A job that is not on the queue** (no such id, in history, still fetching its NZB, no id at all), or ids that are none of its files, is `{"status":false,"nzf_ids":[]}`: it removed none, as 4.5.4 answers `delete_nzf` for them. `move_nzf_bulk` of 4.5.4 never looks, and answers `{"status":true,"nzf_ids":[...ids]}` for any ids after moving none; this says it moved none.
- **The parameters are checked as 4.5.4 checks them.** `delete_nzf` wants a `value` and a list in `value2` (`expects two parameters`). `move_nzf_bulk` wants a `value`, an `nzf_ids` list and a `name` of `top`, `bottom`, `up` or `down` in any case, and for `up` and `down` a `size` that is a number but not zero (`expects one parameter` for anything else, a way it does not have included).

### Decisions of the bulk deletes, the orphans and the work modes

- **`queue` `delete` `all` keeps files unless `del_files`**, as `purge` does here. 4.5.4's `remove_all` always takes the data. The same operation answers the same way, and a client that wants the files gone says `del_files=1`.
- **An orphan is a work directory, not a folder of the incomplete directory.** A failed job's folder is its row's (4.5.4 registers the retryable ones as well), a completed job's folder is in `complete_dir` and was never an orphan, and a folder in the work directory that the engine did not make (`not-a-job`) is not listed and not touched.
- **`add_orphan` of what is not an orphan is `item does not exist`**, where 4.5.4 says `true` after doing nothing. `delete_orphan` says `true`, because afterwards the orphan is not there.
- **`unblock_server` asks every server and any name**, and `disconnect` does nothing. The first is the nearest thing this build has to 4.5.4's unblock, and the second has nothing to close.
- **`watched_now` does not wait for the look** and takes a file after one second of quiet, 4.5.4's rule, where a poll takes it after five. A one-second window is shorter than a slow copy's stall, and a file taken at such a stall is an NZB that does not parse, which is left where it is with a warning and read again when it changes.
- **The cancel stops a stage the board names.** The board is the engine's last word, a moment old; a job that finished meanwhile is answered as not in post-processing.

### Tests

| File | What it proves |
| --- | --- |
| `tests/sab_act.rs` | `value=all` of a queue delete is a purge with the search lower-cased, a word in a list is an id, and the three words of a history delete in any case with `search`, `archive` and `del_files` read |
| `tests/dispatch_bulk.rs` | The bulk words against a real dispatcher, store and engine: 1,120 rows archived and deleted in pages, each word taking its own outcome, `search`, no row that is not finished touched, `archive=0` taking the archived rows too, `del_files` discarding the work directories of failed jobs (an archived one among them) and no other folder, a work directory another job's NZB holds kept, and a delete that races a job finishing |
| `tests/sab_orphans.rs` | The four actions of `status` read a name as it was sent, say `item does not exist` with none, are matched exactly, are the full key's, and `fullstatus` lists its folders in JSON and XML |
| `tests/dispatch_orphans.rs` | An orphan a real run left is discarded and the directory of the job that runs, a suspended job's, a failed job's (archived or not) and a name the engine has no directory for are kept, a refused directory is said and the others go, the NZB of an orphan is given only for an orphan, and with no engine nothing is one |
| `tests/add_stored.rs` | The NZB of a work directory is a waiting job named as an upload is, from a file of the server, and bytes that are not the directory's are refused and add nothing |
| `tests/sab_probe.rs`, `tests/dispatch_probe.rs` | `unblock_server`, `disconnect` and `watched_now` read nothing else, and the probe of a held queue an hour away is made at once, again when the servers are still down without failing a job, and not at all when nothing is held for them |
| `tests/watch.rs` | The tracker's window (a look soon after a poll takes only what has been quiet for the second, a change starts it again, a zero window needs two looks), and the watcher asked for a look: a settled file is taken without waiting for the poll, a file written in pieces through thirty asks is not, and no watched folder is nothing |
| `tests/sab_nzf.rs`, `tests/dispatch_cancel_pp.rs`, `src/dispatch/tests.rs` | What `delete_nzf`, `move_nzf_bulk` and `cancel_pp` read; every stage of a job that is not in post-processing answered and left as it was; the server step said; and a real job stopped, failed `cancelled` with its directory kept, and resumed by a retry |
| `fusenet-cli`: `serve_bulk.rs` | The words through the binary, in the shapes of the three recordings: the NZB key refused, files kept or taken as `purge` does, `archive=0`, `search`, a job in post-processing left alone, XML |
| `fusenet-cli`: `serve_orphans.rs` | An orphan a real run left is listed by `fullstatus` in JSON and XML; `delete_orphan` discards it and takes nothing for any of seventeen values that are no name of one; 61 orphans go and the job that runs and a folder that is no job's stay; `add_orphan` makes a job that resumes without asking the news server for what the directory held, and a name that is no orphan or has no NZB adds nothing; `add_all_orphan`; the NZB key |
| `fusenet-cli`: `serve_unblock.rs` | `unblock_server` with nothing held connects to nothing; a queue held because the server refuses logins goes on within seconds of the ask where the next probe was 30 s away; `disconnect` ends no session of a download that runs; XML |
| `fusenet-cli`: `serve_watched_now.rs` | At the plan's 5 s poll a file dropped after the first look is a job within 4 s of the ask, a file written in pieces through 3 s is not taken while it is written and no half of it is read, no watched folder is `true` and nothing, the NZB key asks nothing |
| `fusenet-cli`: `serve_nzf.rs`, `serve_post_modes.rs` | A change to a file of a job that waits or downloads is `not implemented` and `get_files` and the queue slot are as they were; a job that is not there is `{"status":false,"nzf_ids":[]}`; the parameter errors; `pause_pp` and `resume_pp` say `not implemented`; `cancel_pp` of a job that is not in post-processing says the item does not exist and the job goes on; the NZB key; XML |
| `fusenet-cli`: `sab_conformance.rs`, `sab_conformance_m11.rs` | `queue_delete_all`, `history_delete_all` and `history_delete_failed` match their recordings, `fullstatus_xml` lists work directories that no job has, and `watched_now` is replayed, all with no row in the deviations file |

## The stop, the log and the folders of the machine

These are the modes that touch the process and its files. Each is the full key's, as every mode that is not an add (`required_access`): the NZB key, the feed key, a wrong key and no key are told `403` before a parameter is read, and nothing stops, is read or is listed. With these, all twelve recordings of M11 replay and `NOT_YET` is empty.

| Request | Answer | What it does |
| --- | --- | --- |
| `shutdown` | `{"status":true}`, then the process exits 0 | The stop that SIGTERM does. [The stop](#the-stop) |
| `restart` | `{"status":true}`, then the process exits 75 | The same stop, with the exit code that asks a supervisor to start the process again |
| `restart_repair` | `{"status":true}`, then the process exits 75 | A `restart` with a line in the log. Every start already does what 4.5.4's repair does |
| `showlog` | An attachment, `application/x-download;charset=utf-8`, named `fusenet.log` | The end of the log and the settings file, with every secret taken out. [`showlog`](#showlog) |
| `config` `name=purge_log_files` | `{"status":true}` | Empties the log and removes the files that rolled over. [`purge_log_files`](#purge_log_files) |
| `browse` `name`, `compact`, `show_files`, `show_hidden_folders` | `{"paths":[...]}` | Lists a folder of the machine, names and kinds only. [`browse`](#browse) |

The three that answer `{"status":true}` are `report()` in 4.5.4, so `output=xml` writes `<result><status>True</status></result>` for them. `showlog` is text and not JSON, so no `output` changes it. `browse` is JSON, and its XML is what 4.5.4's own `XmlOutputFactory` writes for the same list (`tests/sab_browse.rs` holds the documents that `tests/xml-oracle.py` makes).

### The stop

`run()` waits for a signal, and now also for a `StopRequest`, which `Startup` holds and the handler of `shutdown`, `restart` and `restart_repair` asks. The stop that follows is one path, the plan's "Process model", whoever asks.

```mermaid
sequenceDiagram
  participant C as client
  participant H as handler (http/process.rs)
  participant R as run() in serve.rs
  participant A as accept loop (http/accept.rs)
  participant P as fusenet-cli
  C->>H: GET /api?mode=restart&apikey=...
  H->>R: StopRequest::ask(Restart), the first ask decides
  H-->>C: {"status":true}, written to the end
  R->>A: close the listener, tell each connection to finish and close
  A-->>R: no connection left, or 3 s
  R->>R: stop dispatching, engine 8 s, followers 5 s
  R->>R: clean_exit = 1, close the store, release the data directory lock
  R-->>P: Ok(Stopped::Restart)
  P-->>C: exit 75
```

The answer has to be on the wire before the process can go. The accept loop used to return at the stop and leave its connections to their own tasks, which the end of the process cut. It now closes the listener and tells every connection to finish what it is answering and close (hyper's `graceful_shutdown`, which closes a connection with no request in flight at once), and it returns when none is left or after `Limits::drain`, 3 seconds. The request that asked for the stop is in flight, so its answer is written first. A SIGTERM gets the same drain, and a second signal during it still exits at once, with 143 for SIGTERM and 130 for SIGINT.

| Way it ended | Exit code | Clean-exit flag | The next start |
| --- | --- | --- | --- |
| SIGTERM or SIGINT, or `shutdown` | 0 | 1 | Finds a clean exit. A job the stop interrupted is `active` and resumes |
| `restart` or `restart_repair` | 75 | 1 | The same |
| A second signal while stopping | 143 (SIGTERM) or 130 (SIGINT) | 0 | Says that the last run did not stop cleanly, and resumes the jobs |
| The engine or the followers past their deadlines | 0, with a warning | 1 | The same as the first row |
| A failure to start | 2 or 7, as before | | |

The flag and the jobs are what the SIGTERM path always did. The tests read both from the database (`serve_process.rs`): the flag is 1 and the job that was downloading is `active` after `shutdown`, `restart` and `restart_repair`, and the next start finishes it under its own id.

**What a supervisor must set.** fusenet never starts itself, so a restart is the supervisor's. The listener and the lock on the data directory are released before the process ends, so the next start finds both free.

| Supervisor | Setting | Effect |
| --- | --- | --- |
| systemd | `Restart=on-failure`. Leave 75 out of `SuccessExitStatus` and `RestartPreventExitStatus` | `restart` starts the process again and `shutdown` leaves it down. A SIGTERM from `systemctl stop` is a stop the supervisor asked for, which systemd does not restart |
| systemd | `TimeoutStopSec=30` or more | A stop can take 3 s for requests in flight, 8 s for the engine and 5 s for the followers |
| Docker | `restart: on-failure` | The same as systemd's `on-failure`: 75 restarts, 0 does not |
| Docker | `restart: always` or `unless-stopped` | Any exit code restarts, so `shutdown` is a restart too. Only a stop by `docker stop` stays stopped under `unless-stopped` |
| Docker | `stop_grace_period: 20s` or more | The default of 10 s is shorter than the worst case of a stop. A kill after it is a crash by the plan's rules, and nothing is lost |
| No supervisor | none | The process ends. A shell shows 75 after `restart` |

### Decisions of the stop

- **75, `EX_TEMPFAIL`, is the exit code of a restart.** It is the code sysexits.h gives a temporary failure, for which trying again is the answer. No other path of fusenet uses it (0 to 7, 130 and 143 are taken). It is not 0, because `Restart=on-failure` and Docker's `on-failure` do not restart a process that exits 0. It is named `RESTART` in `fusenet-cli/src/exit.rs`, and it is in the exit code tables of the CLI's README and in `fusenet serve --help`.
- **The first ask decides.** A second request while the stop runs is answered `{"status":true}` and changes nothing: a `shutdown` after a `restart` does not turn the restart into a shutdown, and no second stop starts. The test holds a request in flight with half a body, asks for `restart`, finishes the held `shutdown` and reads exit 75.
- **The answer is sent before the stop begins.** 4.5.4 sends it too, and it exited before the body in the recording (`shutdown.body` is a note about that). Here the client reads `{"status":true}` to its end, with the length it was promised.
- **A SIGTERM waits up to 3 s for requests in flight.** It is the price of the drain, and it is the right one for a stop whose answer a client is waiting for. A request that never ends holds the stop for the 3 s and no longer (`a_request_that_never_ends_holds_a_requested_stop_for_the_grace_and_no_longer`).
- **`restart_repair` is a restart.** 4.5.4 sets a flag so that the next start rebuilds its queue from the folders. A start here always reconciles the store with the work folders (the plan's "Sequence: restart recovery"), so there is no flag to set, and the log says that the request was made.
- **No restart by the process.** 4.5.4 waits a second and executes itself again. fusenet does not, so that the listener, the lock and the database are closed by the time anything starts.

### `showlog`

4.5.4 answers its log file, then its settings file, as one attachment, with what is secret taken out. fusenet answers the end of `<data_dir>/logs/fusenet.log` and `config.toml` in the same way, with the header, the headers (`Content-Type: application/x-download;charset=utf-8`, `Content-Disposition: attachment;filename="fusenet.log"`, `Cache-Control: no-store`) and status 200. A `Range` is not honoured, as the recording shows (`showlog_head` asks for `-r 0-200` and gets the whole file with 200), and `output` is ignored.

The text is built in `sab/showlog.rs` from what `http/process.rs` read: at most the last 4 MiB of the log, read from a line's start and never from the file's start (`Logs::tail` seeks to the end and reads one byte before the cut to know whether it is at a line's start), and the settings file when it is 1 MiB or less. Both reads and the passes over the text run on a blocking thread. The text is 5 MiB at most, and each pass copies it, so a request peaks at about five times that (inferred from the passes, not measured), however big the log is (HP16). The rules run in this order.

| Rule | What it takes out | 4.5.4 |
| --- | --- | --- |
| The setup token's lines | Every line that starts with `fusenet: setup token: `, from any run. The log must show the token, and the answer must not | None |
| Keys named for a secret | In the settings file, parsed as TOML, the value of every key with `key`, `password`, `token`, `secret`, `hash`, `login` or `user` in its name becomes `<REMOVED>`. Inline tables and arrays of tables are read too, and comments and layout stay | A regex over lines for `apikey`, `api`, `user`, `username`, `password` and the notification keys |
| The redactor | Every secret value the server holds, as it is and percent-encoded, and the value after `apikey=`, `password=`, `token=` and the other names, in the log and the settings text | None. 4.5.4 keeps its own regex for JSON pairs |
| Runs of letters and digits | Every run of 25 or more ASCII letters and digits becomes `<HASH>`, all of it | The first 25 of a run, so the last seven characters of a 32 character key stay |
| The user's name | The name in `LOGNAME`, `USER`, `LNAME` or `USERNAME` becomes `<USERNAME>` where it is a word of its own | Anywhere, so `malice` becomes `m<USERNAME>` for a user `alice` |

`secrets.toml` is never read, and the text says nothing of it. A key that ends in `_env` or `_file` only says where a secret comes from (`api_key_env = "FUSENET_API_KEY"`), and the secret is not in the file. It is shown, because it is what someone who reads the log needs, and the secret behind it is found by value if it ever reaches the log. An empty value is shown as it is: `password = ""` says that nothing is set. A settings file that does not parse is not shown, since no rule can read it, and the text says so. One too big to show, or one that cannot be read, is left out with a line that says so.

What this cannot find. A secret that the server holds is found wherever it is in the text. One it does not hold can only be found by its name or its length. The UI password is such a one, since only its hash is kept: the plain password is removed after a name (`password=`, `"password":"..."`) and nowhere else, and the server never writes it unnamed. A secret of fewer than four characters is not matched by value, as in every log line.

### `purge_log_files`

4.5.4 rolls its log over and deletes the older files, so the current log is a new empty file. fusenet has one log file, which moves to `fusenet.log.1` once it is 10 MiB or more, at the start or before the next line. The purge is the same in effect: `Logs::purge` empties the current file and removes every `fusenet.log.<digits>` file in the log directory. The log keeps working, and the file holds only what is written after the purge.

- **The file is emptied through the handle the server writes with.** That handle appends, and every line is written under the one lock `purge` takes, so a line written during a purge lands after the last byte, which is the first, and never after a hole of zeroes, and a line is never cut. `logs.rs` runs four writers through twenty purges and holds that, and it fails when the file is opened for writing and not for appending.
- **Only the log directory, and only those names.** `fusenet.log.old`, `fusenet.log.1.bak`, `notes.txt` and a directory named `fusenet.log.3` stay. A link named `fusenet.log.2` is unlinked and never followed, and what it points at is not touched.
- **A purge that fails** answers 500 with a line in the log. 4.5.4 has no such answer.

### `browse`

The answer is `{"paths":[{"current_path":<folder>},{"name":"..","path":<above>,"dir":true},{"name":..,"path":..,"dir":<bool>}...]}`, and with `compact` it is `{"paths":[<path>,...]}` of the folder above and the entries of the folder that holds `name`, as a typeahead asks for them. The rules are those of `pathbrowser` (`crate::browse`).

| Rule | What it does |
| --- | --- |
| The name | Trimmed. `~/` is the home folder of the process (`HOME`), a relative name starts there, and `.`, `..` and `//` are made plain by the text of the path and not by where a link goes. An empty name is the root, and a name of white space is the home folder |
| A name that is no folder | The nearest folder above it that can be listed, as 4.5.4 walks up. The root is the end |
| Order | Folders, then files (only with `show_files`), each group by lower case name. Two names that differ only in case come in one order, the name itself breaking the tie |
| Hidden | A name that starts with a dot, folder or file, only with `show_hidden_folders` |
| Junk | Folders named like the 17 of 4.5.4's list (`boot`, `cache`, `trash`, `$recycle.bin`, `.spotlight` and the rest, in any case) never, hidden ones asked for included. A file of one of those names is a file |
| A link | A folder when `stat` says what it points at is one. Any other link, dangling or looping, is a file. The entry has the link's own name and path and says nothing of where it goes |
| The flags | `compact`, `show_files` and `show_hidden_folders` are `bool_conv`: the truth of `int(value)`, so `2` is on and `true` is off |

Three things differ from 4.5.4.

- **At most 5,000 entries**, not counting the folder and the one above it. The cut is made after the sort, so what is left out is the end of the list: 3,000 folders and 3,000 files give the 3,000 folders and the first 2,000 files. The entries that are kept are held in a heap of 5,000, so a folder of ten million names costs time and no memory. The answer has no marker for the cut, because a second member in it would turn the XML root from `<paths>` to `<result>`.
- **A folder that cannot be listed is answered as the one above it is.** 4.5.4 lets the error through, which is a 500 page with the system's words in it. The test of an unreadable folder looks for `denied`, `errno` and `os error` in the answer.
- **A name that is not UTF-8 is shown with U+FFFD in its place**, in the name and in the path. That path names no folder when it is asked for again.

**Any folder of the machine may be listed, for the full key.** The reasons are these. The full key already reads every key and password of the settings (`get_config`), so a list of names tells it less than it has. `browse` opens no file: a pipe and a file nobody may read are listed at once. `local_roots` governs the files `addlocalfile` may read, which is a different thing, and the plan's rule S-B15 is about reading content. A folder picker that stopped at the folders the server uses could not pick one it does not use yet, which is what the picker is for. The settings API cannot point a folder anywhere (`set_config` has no path of the downloads on its allowlist), so this is not an argument from what the key can already write. `serve_browse.rs` sets `local_roots` to one folder, lists another and a file in it, and then asks `addlocalfile` for that file, which is refused.

### Decisions of the log, the folders and the replays

- **The log's end, and not the whole.** A log is 10 MiB before it rolls, and the whole of it in an answer is the memory of a request that the full key can repeat. 4 MiB is about 30,000 lines.
- **The setup token's lines are found by their start.** `announce` writes the line raw, so it starts the line, and `SETUP_TOKEN_LINE` is the one constant that writes it and finds it. The 32 hexadecimal digits of the token are also a `<HASH>`, so the answer is safe twice. A line that only says "setup token" in its text is kept.
- **`browse` replays on a folder the replay makes.** The recording lists `/tmp/sabrun/dl`, which holds `complete` and `incomplete`. The replay makes `sabrun/dl` with those two in the scratch folder and swaps the path in the request, so the type tree is that of the recording.
- **`showlog_head` is compared by status and content type.** Its body is a log, which no shape says anything of. The request is `-r 0-200`, and the recording shows 200 and the whole file.
- **`shutdown` replays on a server of its own, last.** The process exits, so the replay starts one more server for it, asks it, compares the status and the content type with the recording, and checks that the body is the 15 bytes of `{"status":true}` and that the process exited 0.

### Tests of the stop, the log and the folders

| File | What it proves |
| --- | --- |
| `tests/stop_request.rs` | One stop: the first ask decides and a later one is told it was late, a wait that began before or after the ask hears it, 200 asks at once start one, and clones are one request |
| `tests/sab_stop.rs` | `shutdown`, `restart` and `restart_repair` planned as a stop for the full key with any other parameter, the exact match of the three names, who may ask, what each ends as, and the answer in JSON and XML |
| `tests/accept_drain.rs` | The accept loop at a stop: an idle connection closes at once and the loop returns, the loop returns only after the request in flight is answered whole, what outlasts the grace is left behind, half a head holds nothing, and the grace is 3 s by default |
| `tests/logs.rs` | The log on a real file: its path, the end of it at a line boundary (every cut, an empty file, a file of 6 MB), a purge that removes the rolled-over files and nothing else, follows no link, is the same twice, and runs while four writers write, with no partial line, no hole and every line written after it |
| `tests/sab_showlog.rs` | Who may ask, the attachment's headers, the setup token's lines, a held secret in the log and the settings, the names of the redactor, every key of a settings file named for a secret (inline tables and arrays of tables too), `_env` and `_file` and empty values kept, a file that does not parse left out, runs of 24, 25 and 40, and the user's name at word boundaries |
| `tests/browse.rs` | Real trees: the order and its tie, hidden names, the junk list, an empty folder, a file and a missing path as the name, the root, a path made plain with a home folder and without, links of every kind, a pipe and an unreadable file listed with no read, an unreadable folder, names that are not UTF-8, and 6,000 entries cut at 5,000 after the sort, with folders and files, at 5,000 and at 5,001 |
| `tests/sab_browse.rs` | The name and the three flags as 4.5.4 reads them, the folder `compact` lists, who may ask, the answer built from a listing in JSON (escapes included) and in XML (the documents of 4.5.4's `XmlOutputFactory`) |
| `fusenet-cli`: `serve_process.rs` | The three modes through the binary with a job half downloaded: the answer whole, exit 0 and 75, the clean-exit flag, the job `active` and finished by the next start, the XML answers three modes twice over, the four refused credentials stop nothing, a second stop during the first, a SIGTERM during a requested stop (143, and no clean exit), and a request that never ends holding the stop for the grace |
| `fusenet-cli`: `serve_showlog.rs` | HP21 for `showlog`: ten secrets set to values the test knows and written into the log, and none in the answer, nor percent-encoded, nor the user's name; the setup token of two runs in the log and in no answer; the wire (headers, every `output`, `Range`, a form body); the refused credentials; a log of 6 MiB; and the purge on a real directory with a link out of it |
| `fusenet-cli`: `serve_browse.rs` | A real tree on the wire in JSON, XML and the compact form; a file, a missing path, `~/`, a relative name, a link; the cut; names that are not UTF-8, a pipe and an unreadable file and folder; `local_roots` not governing `browse`; the refused credentials |
| `fusenet-cli`: `sab_conformance_m11.rs` | All twelve recordings through the binary with no row in the deviations file: `browse` on a folder it makes, `showlog_head`, and `shutdown` on a server of its own |

Run the stop's tests with `cargo test -p fusenet-cli --test cli serve_process::` and the others of this section with `serve_showlog::` and `serve_browse::`.
