# Serve: searching and grabbing in the UI, and the Indexers page

The UI's Search page searches every indexer at once as the aggregate feed does, marks the releases a job already has, says where a grab would put each one, and grabs with one click; the row then follows the job. The Indexers page lists each indexer with its health and limits, adds one from a preset or by its address, edits it, switches it, tests it and deletes it, writing `config.toml` through the config writer so that the change is live. This is milestone M8 of `docs/web-server/plan.md` (the Search and Indexers pages, one-click grab, HP13); the README of `crates/fusenet-server` says how each is built.

## Sub-features

- `ssg-search` `GET /search?type=search|tv|movie|music&q=&season=&ep=&cat=&indexer=&offset=` asks no indexer until it has a `q` or a `type`. A search lists up to 50 releases of the aggregate (the API's order, a post that two indexers list once, as the better priority's copy, with a badge that counts its sources and names them and a disclosure of every copy), each with its title as text, indexer, size, age, Newznab category and the category a grab would put it in; the page's address holds the search. A type or a season that makes no sense is a sentence and no request to any indexer.
- `ssg-errors` an indexer that fails is a note above the results with its name and what it said (`Other: Request limit reached. Try again in 1 minute.`), and the others' releases are listed.
- `ssg-category` the category a grab lands in is the one `[[category]]` picks for the release's number (HP13); the picker beside the results overrides it for the next grabs, and the page says that a grab into a category an app watches shows in the app's queue.
- `ssg-grab` Grab posts `/search/grab/{release}` with the visitor's token, adds the job (source `grab`, `grab_origin` `ui`, the release linked), and the row's cell becomes a chip that follows the job: Queued, Downloading with a percent, Verifying and so on, Completed or Failed. It asks the server again every two seconds until the job is done. A later search marks a release that a job has, whoever added it (by its release, its NZB, or its name).
- `ssg-sources` a release that several indexers list is one row: `3 sources` and their names in the order a grab tries them, and a `<details>` whose table has each copy's indexer, age, size and grabs and a Grab of its own. The row's Grab tries the copies in that order and takes the first whose indexer can give the NZB (a takedown, a page that is no NZB, a limit, a hold), the job is linked to the copy it took, the row says `from <indexer>` beside its chip, and when every copy is refused the answer lists each source and its reason. The journey sees the badge, the disclosure and the source of a job on the two-source rows it already has; the rest (the copies' Grab, the fallback, the photographs of the page closed and open) is `crates/fusenet-cli/tests/serve_ui_sources.rs` and `serve_ui_sources_browser.rs`, which keep their PNGs in `target/verify-evidence/search-sources/`.
- `ssg-indexers` `GET /indexers` lists each `[[indexer]]` with Working, Not tested yet, Held for N minutes, Key refused or Off, the last error, and the searches and grabs counted against its limits. An indexer nobody has asked tests itself when the page loads it.
- `ssg-edit` Add (from a preset, or by name, address, API path and key), Save, Turn off and on, Delete and Test post under `/indexers/` with the visitor's token. Each is checked, in a sentence if wrong, then written to the file through the config writer, and the indexer set is the new one at once. An id that was used is never given again. A key is shown as `**********`, and what is posted back as that, or empty, keeps it; a key that comes from the environment or a file is not edited here. `Allow private address` comes with a warning.
- `ssg-escape` a release's title, an indexer's name and an indexer's error are text on both pages, and no link carries an indexer's key.

## How to get to it (user POV)

- Open `/search`, type, press Search, press Grab. Open `/indexers` to see the indexers, or add one.

## Driving it with scripts/serve-search-grab.sh

Preconditions: `PAYLOAD="a.bin:2000000" scripts/launch.sh --part-size 100000 --serve --serve-news --serve-indexer --slow 100000`, then `scripts/doctor.sh` is all `ok`. A Chrome (`google-chrome`, `chromium`) and Node 22 or later are on the `PATH`; without them the journey says `SKIP`.

- **`serve-search-grab.sh`.** Sets a password, starts two more indexers (Other, Dup), signs in through the form, opens Search (no indexer asked), lists the newest releases and compares them with `GET /api/v1/search`, rate limits Other and reads the note, pauses the queue and clicks Grab (the row says Queued, and the API's queue has the job in `tv` with its release linked and `grab_origin` `ui`), reads the badge and the disclosure of the three rows that two indexers list, takes the Search screenshots, resumes (Downloading with a percent, then Completed, the row naming the source the job came from, and the history agrees), searches again (the release is marked, the others still offer Grab), holds Other again and reads the Indexers page, takes its screenshots, and presses Test, which lifts the hold. Evidence: `$RUN/evidence/serve-search-grab/` (`result.txt`, `search-<desktop|phone>-<light|dark>.png`, `indexers-<desktop|phone>-<light|dark>.png`, `problems.json`, `browser.txt`).

## Gotchas

- The queue is paused for the click so that Queued is a state the page can be seen in; the download itself takes about 5 s at the throttled speed, and the row polls every 2 s, so Downloading is seen for two or three polls.
- The fake indexer ignores the key for caps, so a wrong key shows only on a search; the page's Test of an indexer with a wrong key says Working.
- Every release of the three indexers has the same NZB, so a second grab is a duplicate by content only if `no_dupes` is on.
- Adding a preset (a real indexer on the internet) is not driven here: the Rust tests write one to the file and read it back, and nothing is asked of the internet.
