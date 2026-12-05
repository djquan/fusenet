# Serve: what history says while a job finishes, and how Sonarr removes it

Sonarr polls `queue` and then `history` (both with `category=tv`), imports from history's `storage` when a slot says `Completed`, deletes the folder itself and then calls history delete. `fusenet serve` must say `Completed` only when the folder is whole, in the folder Sonarr will look in, and a delete must leave nothing behind. This is `HP4` of `docs/web-server/plan.md`.

## Sub-features

- `shh-statuses` every status a poll shows is one of Sonarr's sixteen (`Grabbing Queued Paused Checking Downloading QuickCheck Verifying Repairing Fetching Extracting Moving Running Completed Failed Deleted Propagating`), and a job that was seen is in the queue or in history at every poll after, never in neither. The queue is read first, as Sonarr does.
- `shh-completed` at the first poll that shows `Completed`, `storage` is `$WEB_COMPLETE/tv/<name>`, `name` is the folder's name, `category` is `tv`, and the folder holds exactly the post's files, byte for byte, checked at that moment. The work directory is gone and the queue is empty.
- `shh-remove` Sonarr's removal: the folder is deleted by the client, then `mode=history&name=delete&value=<id>&del_files=1&archive=1` answers `{"status":true}` though the folder is already gone. The row leaves the default history and is in the archive (`archive=1`), still `Completed`.
- `shh-failed` a post whose articles no server has ends `Failed` with a `fail_message`, its `storage` is the engine's work directory under `$WEB_WORK`, and nothing is published. `mode=history&name=delete&value=<id>&del_files=1&archive=0` answers `{"status":true}` and removes the directory and the row, with no archive row.

## How to get to it (user POV)

- Add a release in Sonarr, watch it import, remove it from Sonarr's activity. By hand: `curl "$WEB_URL/api?mode=history&category=tv&apikey=KEY"` shows the slot.

## Driving it with scripts/serve-history-handoff.sh

Preconditions: `FIXTURE=dod3-obfuscated-rar .claude/skills/verify/scripts/launch.sh --serve --serve-news --slow 40000`, then `scripts/doctor.sh` is all `ok`. The fixture is a RAR set with PAR2 data and obfuscated names, 364 KB in 10 KB articles; at 40 kB/s for each of four connections the download lasts about three seconds, long enough to poll.

- **`serve-history-handoff.sh`.** Adds the post as `Some.Show.S01E01` under `tv`, polls every 100 ms to the first `Completed` (`polls.txt`, one line a poll), checks the folder at that poll, removes the job as Sonarr does, then adds a hand-written NZB whose message ids no server has (`Gone.Articles.S01E02`) and does the same for `Failed`. Evidence: `$RUN/evidence/serve-history-handoff-completed/` and `-failed/` (`polls.txt`, `slot.json`, `statuses.txt`, `gaps.txt`, `folder-at-completed.txt`), and the curl evidence of the adds and the deletes.

## Gotchas

- A poll every 100 ms sees `Downloading` and then `Completed`: the server's own steps (verify, unpack, move, sync) end within milliseconds on this fixture, so the journey does not see `Verifying`, `Extracting` or `Moving`. It asserts the set it sees is within Sonarr's sixteen, not that it sees them.
- A history delete of a row that is still in post-processing cannot be driven from outside: the window is milliseconds, in `Verifying`, `Repairing`, `Extracting` or a server step. `crates/fusenet-server/tests/dispatch_rule.rs` holds the rule for it (its row of HP1's M3 table), and `dispatch.rs` the deletes that can be driven.
- `Completed` is checked at the poll that shows it, not before: a `Completed` over an unfinished folder fails the `shh-completed` hash check.
