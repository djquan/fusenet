# Serve: the aggregate Newznab feed

An app reads every indexer at once through `fusenet serve` at `/newznab/api` or `/api?t=`, with Newznab's `t=caps`, `t=search`, `t=tvsearch` and `t=movie`. fusenet asks each indexer for what it can answer, groups the releases that two indexers list into one (the feed serves its best copy, and the Search page the others), puts them in order, and answers with the caps of all of them and one RSS with a link of its own on every item. This is milestone M7 of `docs/web-server/plan.md` (HP9 and HP10); the README of `crates/fusenet-server` ("The aggregate feed and the search") says what each answer is.

## Sub-features

- `sna-caps` `t=caps` is the union of the indexers' caps under `<server title="fusenet"/>`: every function any of them offers with every parameter any takes, the standard categories, and `limits max="100" default="100"`. Each indexer is asked for its caps once.
- `sna-sonarr` Sonarr's test is `t=caps`, then an id-less `t=tvsearch&cat=...&extended=1&offset=0&limit=100`, which must return an item. It passes on `/newznab/api` and on bare `/api`, and the two answer alike.
- `sna-rss` a request with no text and no id reaches every indexer once, as `t=tvsearch`, or as `t=search` with no `q` for one that has no tv search. A request with ids and no text skips an indexer that lists none of them; a request with text goes to every indexer that has the function or a search.
- `sna-fold` one post that two indexers list (the same title, within 2 hours, within 1 % of the size) is one release, the copy of the indexer with the better priority, then the newest; the other copies are not in the feed.
- `sna-order` the releases come newest first, with `<newznab:response offset total>`. Pages of any size hold every release once, in the order of the page that has them all, and cost the indexers nothing after the first.
- `sna-links` every `<link>` and `<enclosure>` is `http://<host the app used>/{id}/download?apikey=<feed key>&link=<38 character token>&file=<title>` with the `id` of the indexer that listed the release. No indexer's key and not the full key is in any answer.
- `sna-keys` the feed key and the full key open it (the feed key also as `X-Api-Key`); no key, a wrong key and the NZB key are 401 with Newznab error 100; `POST /newznab/api` is 405.
- `sna-down` an indexer that cannot answer is left out and the others do; when none can the app is told why (429 with `Retry-After` for a limit or a backoff, 502 with error 900).

## How to get to it (user POV)

- Add `http://fusenet:7272` as a Newznab indexer in Sonarr or Radarr with the feed key as its API key, and path `/newznab/api` (or `/api`); `curl "http://host:7272/newznab/api?t=tvsearch&cat=5000&apikey=FEED"` does the same by hand.

## Driving it with scripts/serve-newznab-aggregate.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-indexer`, then `scripts/doctor.sh` is all `ok`. The launch lists indexer 3 (`Show`, 8 episodes an hour apart). The journey starts two more fake indexers, `Other` (4: 6 episodes, half an hour behind the first) and `Dup` (5: `Show`'s first three episodes again, with `priority = 10`), appends them to `$WEB_DIR/config.toml` and has the server reload it. Their request files are `$RUN/indexer-4.requests` and `$RUN/indexer-5.requests` and their faults files `$RUN/indexer-N.faults`.

- **`serve-newznab-aggregate.sh`.** Fetches caps on both paths and compares them, runs Sonarr's request on both paths and checks the 14 releases (not 17: three are folded), their order and dates, that indexer 5 has the three it lists twice and indexers 3 and 4 the rest, the links, a download through one of Other's, pages of 5 (5, 5, 4 and 0 releases, no repeat), that the same request and all the pages cost the indexers nothing, an id search, the keys, and a rate limit on indexer 4 that leaves its releases out of the answer. It ends by searching the log, the output and the database for every indexer's key. Evidence: `$RUN/evidence/serve-newznab-aggregate-*/`, `$RUN/aggregate-*.xml`.

## Gotchas

- The aggregate holds its merged list for 10 minutes by the request without `offset` and `limit`, so the pages of the journey cost no search. The journey cannot show a deeper page: the fake indexers answer 100 releases a page, and the pure paging test (`crates/fusenet-server/tests/aggregate_rules.rs`) and `crates/fusenet-cli/tests/serve_aggregate.rs`, which give indexers pages of 10 and 25, do.
- A rate limit holds the indexer for the `Retry-After` it gave (30 s), so the journey does it last.
- Dates are the fake indexers' own (`NEWEST` is 1700000000, the 14th of November 2023); nothing in the aggregate reads the clock for them.
