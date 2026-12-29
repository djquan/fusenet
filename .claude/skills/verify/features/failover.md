# Failover to a backup server

With two `[[server]]` tables, the one with the lower `priority` is asked first. An article it answers `430` for, or sends damaged, is asked of the next server, and an article is missing only when every server that can still be used has said no. A server that refuses the login is given up for the job. This covers the plan's definition of done item 8.

## Sub-features

- `fo-covered` the output is byte-identical although the primary lacks articles, no `segment_missing` event is sent, the job runs `queued>downloading>verifying>completed`, and nothing was damaged or repaired.
- `fo-exact` the primary is asked for every article once; the backup is asked for exactly the articles the primary lacks, and for no other.
- `fo-report` the `completed` event's `servers[0].articles_missing` and `servers[1].articles_fetched` equal the number of articles the primary lacks. Only the backup reports rescued segments, one per gap.
- `fo-auth` a primary that refuses the login is reported by a `server_unavailable` event naming server index 0 (the first server) and the `481`, is asked for no article, and the backup serves the whole post. Each segment counts as supplied by the backup, with no rescue credit because the primary received no article request.

Not driven here: retries on one server, backoff, the penalty box, connection limits and the backup hanging up when idle (the engine's `matrix`, `resilience` and `failover` tests do), and a post whose articles are missing on every server (exit 4 `incomplete`, or a repair if the PAR2 data covers them; see [json-and-exit-codes](./json-and-exit-codes.md) and [repair](./repair.md)).

## How to get to it (user POV)

- A config with a second `[[server]]` table and `priority = 1`.
- The backup opens connections only when there is an article for it.

## Driving it with scripts/failover.sh and scripts/failover-auth.sh

Preconditions:

- For `fo-covered`, `fo-exact`, `fo-report`: `PAYLOAD="a.bin:300000 b.bin:150000" .claude/skills/verify/scripts/launch.sh --backup --missing 0.2@fusenet.test --missing 1.1@fusenet.test`. `--backup` starts a second server on its own port with the same files and no faults, and adds it to `$CONFIG` with `priority = 1`; `--missing` applies to the first server only. `$RUN/backup-stats` holds the backup's counters.
- For `fo-auth`: `scripts/launch.sh --backup --auth-fail`.
- `scripts/doctor.sh` is all `ok`; with a backup it also checks the backup's process, port and greeting.

- **`failover.sh`.** Asserts the first three items from the exit code, the output hashes, the events, the `completed` event and the two servers' per-article counters. It runs in the default mode, as a user does. Evidence: `$RUN/evidence/failover/`.
- **`failover-auth.sh`.** Asserts the fourth, also in the default mode. Evidence: `$RUN/evidence/failover-auth/`.

## Gotchas

- Message-ids are `<file index>.<part>@fusenet.test`, file index 0-based in name order of the payload files, part 1-based, so `0.2@fusenet.test` is the second article of `a.bin`.
- The first server's `stats` and the backup's `backup-stats` are separate files. A count from one says nothing about the other.
- `cleanup.sh` stops both servers; it kills only the pids it recorded and only if they still belong to our `serve` binary.
