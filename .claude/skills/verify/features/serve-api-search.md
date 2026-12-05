# Serve: searching and grabbing at /api/v1/search

A client of Prowlarr's API (Organizr, nzb360, a script) searches every indexer at `GET /api/v1/search` and grabs a release with `POST /api/v1/search`, or several with `/api/v1/search/bulk`. fusenet answers a search with Prowlarr's `ReleaseResource` for each release, with its own link as the `downloadUrl`, and a grab puts the release's NZB in the queue as a job that names the release. This is milestone M7 of `docs/web-server/plan.md` (HP10, HP13 and the Prowlarr tier 2 rows for `search`); the README of `crates/fusenet-server` says what each answer is.

## Sub-features

- `sas-list` `GET /api/v1/search?query=&type=tvsearch&categories=5000&indexerIds=-1&limit=&offset=` is a JSON list of the merged releases of the aggregate, each with the 32 fields of `ReleaseResource`. `indexerIds` picks indexers (-1 is all, -2 none), `type` is `search`, `tvsearch`, `movie`, `music` or `book`, and a type or a number that is not one is 400 with a `message`.
- `sas-link` the `downloadUrl` is fusenet's download link with the feed key and a token, and no answer holds an indexer's key.
- `sas-keys` only the full key may search or grab: no key, the feed key and the NZB key are 401 with no body.
- `sas-grab` `POST /api/v1/search {guid, indexerId}` takes the release from the `release` table (so a search comes first), fetches its NZB through the indexer client and adds the job under the release's title. The job completes with the files of the release, in the category whose `newznab` list holds the release's number (5040 goes to the category that lists 5000, and a number no list holds to `*`), and its row in history says which indexer and release it came from (`source` grab, `grab_origin` api_v1).
- `sas-refused` a guid no search listed is 404; a release the indexer has taken down, one over the indexer's grab limit or one on an indexer that is held is 409; both with a `message`, and neither makes a job.
- `sas-bulk` `POST /api/v1/search/bulk` takes a list and grabs it in order, skips what it cannot grab, and answers with the releases it grabbed.

## How to get to it (user POV)

- `curl -H "X-Api-Key: FULL" "http://host:7272/api/v1/search?query=show"`, and `curl -X POST -H "X-Api-Key: FULL" -H "Content-Type: application/json" -d '{"guid":"...","indexerId":3}' http://host:7272/api/v1/search`.

## Driving it with scripts/serve-api-search.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-indexer`, then `scripts/doctor.sh` is all `ok`. The indexer has `grab_limit = 3`.

- **`serve-api-search.sh`.** Searches (the list, its 32 fields, the link and that it downloads, the three keys that are refused, the parameters), grabs `Show.S01E02` and waits for `Completed`, checks the history slot, the folder against `expected.sha256`, the job's row and the `grab` row, tries a guid nobody listed and a takedown, grabs three releases in bulk with one that cannot be grabbed, and uses up the grab limit. Evidence: `$RUN/evidence/serve-api-search-*/`.

## Gotchas

- The grab limit counts every request that reaches the indexer for an NZB, takedowns included: the first grab, the takedown and the bulk grab's one use up the 3, so the next grab is the 409.
- A search comes first because Prowlarr's grab looks the release up in what a search left, and so does fusenet's: a guid that was never listed, or whose release was pruned after 30 days, is 404 "search again".
- The journey does not show a category other than `tv`: the other numbers are in `crates/fusenet-cli/tests/serve_grab.rs`, which sets each release's categories.
