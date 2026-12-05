# Serve: duplicates

`[downloads] no_dupes` (`off`, `discard`, `pause`, `fail`, `tag`) says what `fusenet serve` does with an NZB that has the content, or the name in any case, of a job in the queue or of a job that completed. This is part of milestone M5 of `docs/web-server/plan.md` (HP14); the README of `crates/fusenet-server` ("Duplicates") has the table.

## Sub-features

- `sdu-pause` a duplicate of a completed job is added `Paused` with the label `DUPLICATE`, by content under another name too.
- `sdu-discard` `{"status":false,"nzo_ids":[]}`, and nothing is added to the queue or history. The *arr apps read it as rejected.
- `sdu-fail` an id is answered, and the job is in history as `Failed` with the message `Duplicate NZB`, `retry` true, and not in the queue.
- `sdu-tag` the job is labelled `DUPLICATE` against a completed job, and `ALTERNATIVE` against one in the queue, and is not paused either way.
- `sdu-alternative` a duplicate of a job that waits in the queue is `Paused` with `ALTERNATIVE` under discard, pause and fail (under tag it is `ALTERNATIVE` and not paused); a job that is itself an alternative is not what the next add is compared with.
- `sdu-key` history's `duplicate_key` is `show/1/1` for `Show.S01E01.720p` and null for a name that names no episode.

## Driving it with scripts/serve-dupes.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve --serve-news`, then `scripts/doctor.sh` is all `ok`.

- **`serve-dupes.sh`.** Completes a job, pauses the queue, and for each policy sets `no_dupes` in `$WEB_DIR/config.toml` and reloads with `POST /native/v1/reload` before it adds the same NZB again; then two adds of a variant NZB for the alternative, and a job named like an episode for the series key. Evidence: `$RUN/evidence/serve-dupes-*/` (each add's answer) and `serve-dupes-fail.json`.

## Gotchas

- Force priority (`priority=2`) is never a duplicate, as in SABnzbd 4.5.4, so a client that sends it sees no policy at work.
- The journey changes `$WEB_DIR/config.toml`; launch again for a clean start.
