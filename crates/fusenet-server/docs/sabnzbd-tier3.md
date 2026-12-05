# SABnzbd Tier 3 (M11)

The SABnzbd half of M11 of [the plan](../../../docs/web-server/plan.md) ("SABnzbd API tiers", the Tier 3 row, and M11): the full surface of 4.5.4, past the modes that clients use. [The README](../README.md) says how a request reaches a mode (`sab::plan`, a `Need`, the dispatcher and the config writer); this file says what each part of M11 answers, what the plan left open and which tests hold it. Paths are relative to `crates/fusenet-server`. Each part of M11 has a section here, and a part that is not here is not built.

| Section | What |
| --- | --- |
| [Output as XML](#output-as-xml) | `output=xml` for every mode, by one writer that knows no mode |
| [get_config in full and set_config_default](#get_config-in-full-and-set_config_default) | The 305 keys of 4.5.4's `get_config`, from one generated table and the settings, and the reset of a keyword that `set_config` may write |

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
- **`fullstatus_xml` still deviates.** Its session had folders in its incomplete folder that no job owned, and `folders` lists them as `<item>`s. This build does not look for them until the orphan modes of `status` (`delete_orphan` and the rest) are built, so `folders` is empty. The deviation row says it, and goes when a replay can leave an orphan folder for the server to find. The recordings of `fullstatus` in JSON have `folders: []`.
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
- **A constant is the recording's, even where that is the capture session's.** The recording is 4.5.4's own answer for an install where the feature is empty, so the notification sections keep their defaults: `ntfosd_enable` is 1 there, though fusenet sends no notification of any kind. `max_log_size` (5 MiB) and `log_backups` (5) are 4.5.4's, not fusenet's log, which moves a file of 10 MiB or more aside when the server starts and keeps one. No key was given a setting that has none.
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
| `tests/sab_conformance.rs` (this crate) | Every recording is in exactly one of the `REPLAYED*` lists or in `NOT_YET`, and `NOT_YET` and `REPLAYED_M11` are the twelve recordings M11 owns |
| `fusenet-cli`: `sab_conformance_m11.rs` | `set_config_default` replays against the running binary with no row in the deviations file |

### Replaying the next recordings

`tests/support/replay.rs` has `REPLAYED_M11`, the Tier 3 recordings that a lane has built, and `NOT_YET`, the rest of the twelve that M11 owns (`browse`, `config_set_apikey_refused`, `config_set_apikey_rotates`, `eval_sort`, `gc_stats`, `old_key_after_rotation`, `qstatus`, `rss_now`, `showlog_head`, `shutdown`, `watched_now`). A lane that builds one moves its name from `NOT_YET` to `REPLAYED_M11` and gives it its state in the loop of `fusenet-cli/tests/sab_conformance_m11.rs` (a job, a file, a setting), as `sab_conformance.rs` does for M9's; the server and the request writer are in `fusenet-cli/tests/conformance/mod.rs`. A recording that needs a process of its own (`shutdown`) answers from a second test, which adds its answer to the map before `judge_m11`. A name in both lists, or in neither, fails `sab_conformance.rs` of this crate, so the suite says what is left, and `NOT_YET` is empty when M11 is done.
