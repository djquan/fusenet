# Serve: an indexer's Newznab feed

An app reads one indexer through `fusenet serve` at `/{id}/api` (or `/api/v1/indexer/{id}/newznab`), with Newznab's `t=caps`, `t=search`, `t=tvsearch` and `t=movie`. fusenet passes the request to the indexer, and answers with the indexer's own caps and RSS, but with a link of its own on every item and none of the indexer's key anywhere. This is milestone M6 of `docs/web-server/plan.md` (HP7, HP9, HP10 and HP11); the README of `crates/fusenet-server` ("The indexer client") says what each answer is.

## Sub-features

- `snf-caps` `t=caps` gives the indexer's caps under `<server title="fusenet"/>`: its search functions and their `supportedParams`, its categories as it sent them, and its limits held to the pages fusenet serves: a max of at most 100, and a default no larger than the max. They are fetched once and kept in `indexer_state`, and again after a day. Sonarr caches them for 7 days and builds its requests from them.
- `snf-sonarr` Sonarr's test is `t=caps`, then an id-less `t=tvsearch&cat=...&extended=1&offset=0&limit=100`, which must return an item. Its rule on the caps is `q` in `search`, or `q`, `tvdbid` or `rid` in `tv-search` with `season` and `ep`.
- `snf-links` every `<link>` and `<enclosure>` is `http://<host the app used>/3/download?apikey=<feed key>&link=<38 character token>&file=<title>`. The token is a MAC over the indexer and the release, so it is no use under another indexer's number. The full key is never in a link.
- `snf-nokey` no response, log, process output or database page holds the indexer's key. `release.upstream_url` holds `{{indexer_key}}` where it was, found by value (`apikey=`, `r=`, `/fetch/<key>/`).
- `snf-keys` the feed key and the full key open a feed (the feed key also as `X-Api-Key`); no key, a wrong key and the NZB key are 401 with Newznab error 100; an indexer that is not there is 404.
- `snf-upstream` a request goes upstream as the app sent it, without fusenet's keys: season 0 as `00`, an id the indexer's caps do not list dropped, an id-less `t=movie` as `t=search`. The same request again within 5 minutes is served from the response cache and the indexer sees nothing.

## How to get to it (user POV)

- Add `http://fusenet:7272/3` as a Newznab indexer in Sonarr or Radarr with the feed key as its API key; `curl "http://host:7272/3/api?t=caps&apikey=FEED"` does the same by hand.

## Driving it with scripts/serve-newznab-feed.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-indexer`, then `scripts/doctor.sh` is all `ok`. The launch starts `crates/fusenet-testserver/examples/serve-indexer.rs` (8 episodes of `Show`, each downloading this run's post) and lists it in `$WEB_DIR/config.toml` as indexer 3, `allow_private` (it is on loopback) with `grab_limit = 3`. `$INDEXER_REQUESTS` has a line for each request the indexer got, and `$INDEXER_FAULTS` is its faults file.

- **`serve-newznab-feed.sh`.** Fetches caps on both paths and compares them with the indexer's own, runs Sonarr's two requests, checks the 8 links, searches the response, the log, the process output and the database for the indexer's key, goes through the keys, repeats the RSS request and counts the indexer's searches, and sends season 0 and an id-less movie search. Evidence: `$RUN/evidence/serve-newznab-feed-*/` (each curl's command, headers and body), `$RUN/rss.xml`, `$RUN/served-caps.xml`.

## Gotchas

- The indexer is on loopback, so the launch writes `allow_private = true`. Without it fusenet refuses to ask it (HP12), and a search answers 502 with a message that names the setting.
- The journey reads the database through `python3 -I` and its `sqlite3` module, because the `sqlite3` tool is not installed everywhere.
- `grab_limit = 3` is in the launch config for [serve-newznab-grab](./serve-newznab-grab.md); the feed journey downloads nothing.
