# fusenet-import

What `fusenet import sabnzbd` and `fusenet import prowlarr` do, for someone who switches to fusenet and wants to keep their servers, categories, keys, indexers and connected apps. It reads a SABnzbd `sabnzbd.ini` and a Prowlarr backup, says what fusenet can hold and what it cannot and why, compares that with the config file it is going into, and writes the result through `fusenet-config`'s writer. It owns no terminal output and no exit codes (the CLI does), and no HTTP.

## Entry points

| Item | Role |
| --- | --- |
| `read_sabnzbd(path) -> Vec<Found>` | Reads a `sabnzbd.ini`: both keys, the web login (an `!!!encoded!!!` password decoded as SABnzbd decodes it), the folders and limits, every server and category, and what SABnzbd keeps that fusenet has no place for |
| `read_prowlarr(path) -> Vec<Found>` | Reads the zip of Prowlarr's System, Backup, or the folder it was unzipped into: the Newznab indexers with their numbers, the applications, `ApiKey`, and what is left behind |
| `Found`, `Intent`, `What` | One thing in the source: taken as an `Intent` (a server, a category, an indexer, an app, a key, the password, a setting) with notes on what of it was left behind, or skipped with the reason |
| `Target::existing(&ConfigFile)`, `Target::fresh(text)` | The config an import goes into: the file as it is, or a file that is not there yet |
| `plan(found, &target, &Options, &dyn Passwords) -> Plan` | Decides what each item becomes: added, replaced (only where `Options::replace` names its `Group`: `Replace::ALL` is `--replace`), already there, or left alone. Each `Line` has the CLI's words and the Import page's (`Said`), the page's name for the item (`label`), and the group of an item that differs (`group`). Writes nothing, so it is also the dry run |
| `Origin` | Who imports, in `Options::origin`. `Operator` (`fusenet import`) takes everything. `Web` (the Import page) leaves `scripts_dir` and a category's `script` out, as lines that say they are set only in `config.toml`, refuses a category whose folder fails the server's `WebChecks`, the check of Settings, Categories, and leaves out a setting that Settings, Downloads would refuse (a new `work_dir` while jobs wait, a `watch_dir` that is not a folder), each with the server's words |
| `Plan::lines`, `render(lines, dry_run)` | One `Line` for each item, and the report as text. No secret is ever in it |
| `apply(plan, Destination, &dyn Passwords) -> Applied` | Writes the plan: the config file in one atomic replacement, then each key, then the web password hashed. A key that cannot be kept where it must go is said so, and the others still go |
| `apply_to(plan, &mut ConfigFile, &dyn Passwords) -> InPlace` | The same write into a file the caller keeps hold of: the running server's config writer does that for the Import page |
| `read_prowlarr_in(path, temp)` | `read_prowlarr`, with the private copy of the database made in `temp` (the server's `import/` folder), removed before it returns |
| `Passwords` | The web UI's password rules (`check`, `hash`, `matches`), which the server owns (`fusenet_server::import::ServerPasswords`) and the CLI and the page pass in |
| `configobj::parse` | A reader of the INI dialect of Python's `configobj`, which `sabnzbd.ini` is written in |

## What an import decides

```mermaid
flowchart LR
  A[sabnzbd.ini or Prowlarr backup] -->|read| B[Found items]
  B -->|plan, against the config| C{each item}
  C -->|not in the config| D[added]
  C -->|same values| E[already there]
  C -->|other values| F{--replace?}
  F -->|no| G[left alone, listed]
  F -->|yes| H[replaced]
  D --> I[apply: one atomic write, keys through store_secrets]
  H --> I
```

- An item is the same as one of the config's by what it is, not by its name: a server by host, port and user name; a category by name; an indexer by address and API path, and the same key or the same number (so two indexers that look alike stay two); an app by kind and address; a key by its name.
- Every addition is checked by `Settings::parse`, the same reader that reads the file at run time. An item that fusenet would refuse is skipped with its message, and the others go on.
- A new indexer keeps the number it had. One that the config has, that a deleted indexer once had (`meta.indexer_ids_used` in `<data_dir>/fusenet.db`), or that is over 999 gets the lowest number never used, which no other indexer of the same import wants.
- `--replace` sets the keys the source gives and leaves every other key of that table, and its comments, alone. A list (`newznab`) is added to, never cut. A key that an environment variable or a file holds is never replaced.

## The `configobj` reader

`sabnzbd.ini` is read by `configobj`, which matches each line with regular expressions, and what a line means is whatever those expressions do: `a#b` is `a` and a comment, `a,` is a list of one, `[[x]` is an error. `configobj.rs` matches the same expressions by hand, with the same order of preference and backtracking, and a step budget. The tests run it and `configobj` 5.0.9 over the same files and compare: 27 hand-written files and 3,200 made-up ones (`fixtures/import/configobj/`, made by `scripts/import-fixtures/configobj-oracle.py`, which also checks them again).

The grammar is `configobj`'s (BSD-3-Clause, by Michael Foord and Nicola Larosa; its license is `LICENSE-configobj` and is in `THIRD-PARTY-NOTICES`), and the doc comments in `configobj.rs` quote its regular expressions. No `configobj` code was copied: `configobj` is Python, and the reader is Rust that was written to match what `configobj` does, then held to it by the oracle above. It does not use `configobj`'s source at run time either.

## Tests

- `src/configobj/tests.rs` holds the differential tests above, and the limits: a file over 8 MiB, a line over 16 KiB, sections nested too deep, too many keys, a list over 300 members, and a line built to make the matching exponential.
- `src/sabnzbd/tests.rs` covers `decode_password` (against what SABnzbd's own `encode_password` made), SABnzbd's size units, and every mapping of the ini, one rule at a time.
- `src/backup/tests.rs` makes zips by hand (`crates/fusenet-cli/tests/support/stored_zip.rs`) for the backups no tool would write: names that climb out of a folder, a member that claims 3 GB or is larger than it claims, too many entries, a link where a database should be, and checks that nothing is left in the temporary folder.
- `tests/prowlarr.rs` reads the real backup of `fixtures/import/prowlarr/` field by field, and copies of its database that have been changed into the shapes a real or hostile one has (a number over 999, a settings text over a megabyte, a table gone, a table that is a view that never ends, 5,200 rows).
- `tests/plan.rs` holds the rules of the comparison: what is added, left alone, replaced and unchanged, the numbers of indexers, the keys, the password, and that a second plan changes nothing.
- The imports through the real binary, field by field against `Settings`, are `crates/fusenet-cli/tests/import.rs`; the journey is `.claude/skills/verify/scripts/serve-import.sh`.

## Safety

- The source is hostile. A name in a zip is never made into a path: the database is copied under a name of this crate's own into a private folder (mode 700, a random name) that is removed when the backup is dropped. A zip with a name that could leave a folder, more than 1,000 entries, or a member over 1 GiB, whether it says so or turns out so, is refused whole.
- A text of a row's settings over 4 KiB (an address, a key, the parameters) leaves the row behind, and an item that would make the config file larger than 1 MiB is refused, so a zip of 2 MB can neither fill the memory nor hold the thread that writes the config.
- The database is opened on that copy with SQLite's defensive mode, `trusted_schema` off, `cell_size_check` on, `query_only` and a 2 MiB limit on any value it loads, and refused if its schema has more than 1,000 entries (Prowlarr's has 50), which is stopped while SQLite reads it. Six tables are read, each refused if it is a view, a virtual table or has a column computed on read; at most 1,000 indexers and 200 apps are read, and an indexer or app whose settings text is over 1 MiB is left behind without loading it.
- No secret is in a name, a note or a reason. A `Secret`'s `Debug` prints `**********`, and so does everything that holds one.
- A key that fusenet itself will hold (`api_key`, `nzb_key`, `prowlarr_api_key`) is taken only if it is 8 to 128 letters, digits, `-` and `_`, which is what a key sent in a URL can be.
