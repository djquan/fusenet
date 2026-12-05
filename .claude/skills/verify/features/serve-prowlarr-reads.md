# Serve: Prowlarr's Tier 2 reads

A dashboard (Homepage, Homarr, Heimdall, Organizr, Notifiarr, nzb360) polls Prowlarr's API for how many indexers there are, which fail, how many queries and grabs they saw, and whether all of them work. fusenet answers those reads with the field names and JSON types of Prowlarr's OpenAPI, from its settings and its own record of the requests that reached the indexers. This is milestone M9 of `docs/web-server/plan.md` ("Prowlarr API tiers", Tier 2); the README of `crates/fusenet-server` says what each answer holds, and `crates/fusenet-server/tests/shapes/prowlarr-v1.toml` is the list of fields the tests and this journey read.

## Sub-features

- `spr-meta` `GET /api` with the full key in `X-Api-Key` is `{"current":"v1","deprecated":[]}`; with no key, the feed key or the NZB key it is 401. `GET /ping` is `{"status":"OK"}` with no key.
- `spr-status` `GET /api/v1/system/status` is a `SystemResource` that says `fusenet`, fusenet's version, the url base, the start time of the process, SQLite as the database and the system it runs on.
- `spr-indexer` `GET /api/v1/indexer` is an `IndexerResource` for each `[[indexer]]` (id, name, `enable`, `indexerUrls`, usenet, private, priority), with the caps it has given in Prowlarr's words once it has been asked, and its `status` while it is held. `/indexer/categories` is the standard tree.
- `spr-stats` `GET /api/v1/indexerstats` counts for each indexer the queries, RSS syncs, caps checks (auth queries) and grabs and the ones that failed, by user agent and by the address the app came from, and takes the key in the query as Homepage sends it. `GET /api/v1/history` lists the same events newest first, in pages. Both are the rows of `indexer_event`, which the journey counts in the database.
- `spr-status-list` `GET /api/v1/indexerstatus` lists only the indexers that are held, with `disabledTill` (five minutes after a failure to answer) and the first and last failure; `GET /api/v1/health` says so as an error when every enabled indexer fails and as a warning that names them when some do.
- `spr-testall` `POST /api/v1/indexer/testall` asks every enabled indexer for its caps, all at once: 200 with each valid when they answer, 400 with the same list and the reason when one does not. A test lifts the hold of an indexer that answers, and the hold and its lifting are kept across a restart.
- `spr-grab-string` `POST /api/v1/search` takes `indexerId` as a number or, as Organizr sends it, as the digits in a string.
- `spr-tier-3` What Prowlarr has and fusenet does not build (backup, notifications, applications, config) is 404.

## How to get to it (user POV)

- `curl -H "X-Api-Key: FULL" http://host:7272/api/v1/indexerstats`, or with `?apikey=FULL` as Homepage and Heimdall send it.

## Driving it with scripts/serve-prowlarr-reads.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-indexer`, then `scripts/doctor.sh` is all `ok`. The indexer is 3, `Fake`, with 8 episodes and no faults.

- **`serve-prowlarr-reads.sh`.** Reads every endpoint above and checks each answer's field names against the shape file (`python3` reads the TOML), its values against the launch (the indexer's address, the version of `fusenet --version`, the start of the server), and its counts against the database. It searches and grabs one release, then makes the indexer answer 503 through its faults file and watches it enter the status list, its resource and health; `testall` is 400 with the reason; the server is stopped and started and the hold is still there; the faults are cleared, `testall` is 200, and the hold is gone, also after another restart. A hostile `User-Agent` is a string in the history. Evidence: `$RUN/evidence/serve-prowlarr-reads-*/`.

## Gotchas

- A hold on an indexer (a backoff, a limit, a refused key) comes from a request that failed, so the journey makes one with a fresh query: the same search a second time would come from the 10 minute cache and ask nothing.
- The links in a search answer carry the feed key, so the journey's secret check leaves the feed key out and looks for the full key, the NZB key and the indexer's.
- The start time is compared with the modified time of `web.pid`, which the launch writes right after it starts the server, within 30 seconds.
- The history and the stats count requests that reached an indexer. A repeat of a download served from `nzb/` is no request to it and is in neither.
