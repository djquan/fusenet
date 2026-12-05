# Serve: downloading a release through its link

An app downloads a release from the link in a feed (`/{id}/download?apikey=FEED&link=TOKEN&file=TITLE`). fusenet fetches the NZB from the indexer with the indexer's key, checks it, keeps it in `nzb/` for a day and answers `200 application/x-nzb` with the indexer's bytes. Sonarr then uploads them with `addfile`, and the job names the release. This is milestone M6 of `docs/web-server/plan.md` (HP7, HP11 and V7, V11 of the v2 verification).

## Sub-features

- `sng-nzb` the link answers 200 as `application/x-nzb`, the indexer's NZB byte for byte, with `Content-Disposition` built from the stored title (RFC 6266 `filename` and `filename*`), never from the `file=` an app sent. A `grab` row records the download, its hash and where it came from.
- `sng-cache` the same link again within 24 hours is served from `nzb/` and the indexer sees no second download. The hourly prune deletes an NZB no job needs once its newest grab is over a day old.
- `sng-link` uploading those bytes with `addfile` links the job to the release: the row has the indexer's name and the title, and the job completes.
- `sng-takedown` a release the indexer has taken down (HTTP 404 or 410, or error 300) is 404 with Newznab error 300, a `grab` row that failed, and the indexer is not held for it.
- `sng-limit` the indexer's `grab_limit` is used up: 429 with `Retry-After` and `Request limit reached`, the indexer not asked, while a release already downloaded is still served from disk.
- `sng-keys` no key is 401. A token that does not verify, or one for another indexer, is 404 before the key is looked at. A token that verifies with a wrong key is 410. None of them writes a row.
- `sng-rotate` after `fusenet auth rotate-key feed` the links already out are 410, and a feed asked for with the new key has links that work.

## How to get to it (user POV)

- Sonarr and Radarr do it when they grab a release from an indexer added at `http://fusenet:7272/3`; `curl -O "<link from the feed>"` does the same by hand.

## Driving it with scripts/serve-newznab-grab.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-indexer`, then `scripts/doctor.sh` is all `ok`.

- **`serve-newznab-grab.sh`.** Takes the 8 links of a feed, downloads the newest twice, uploads the bytes with `addfile` and waits for `Completed`, writes two takedowns to `$INDEXER_FAULTS` and downloads those releases, hits the grab limit of 3, tries a missing key, a flipped token, another indexer's number and a wrong key and counts the rows, then rotates the feed key and checks that the old link is 410. Evidence: `$RUN/evidence/serve-newznab-grab-*/`.

## Gotchas

- The launch config's `grab_limit = 3` counts every request that reaches the indexer for an NZB, takedowns included: the download and the two takedowns use it up, so the fourth is the 429.
- A link is signed with `meta.link_secret` and valid for 30 days. The journey cannot move the clock, so expiry and the 24 hour edge are in `crates/fusenet-server/tests/indexers_clock.rs`, which holds a manual clock.
- After `rotate-key feed` the journey sends SIGHUP, because the server was started with `--listen` and its config names no address for the CLI to ask.
