# SABnzbd Tier 3 (M11)

The SABnzbd half of M11 of [the plan](../../../docs/web-server/plan.md) ("SABnzbd API tiers", the Tier 3 row, and M11): the full surface of 4.5.4, past the modes that clients use. [The README](../README.md) says how a request reaches a mode (`sab::plan`, a `Need`, the dispatcher and the config writer); this file says what each part of M11 answers, what the plan left open and which tests hold it. Paths are relative to `crates/fusenet-server`. Each part of M11 has a section here, and a part that is not here is not built.

| Section | What |
| --- | --- |
| [Output as XML](#output-as-xml) | `output=xml` for every mode, by one writer that knows no mode |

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
