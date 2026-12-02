# Unrepairable posts fail fast

When the slices lost to missing or damaged articles outnumber the recovery blocks the post offers, `fusenet download` stops as soon as that is known, exits 4 with `error` `unrepairable`, and does not download the rest of the post or any recovery volume. The files that did arrive stay in the work directory. This is the plan's definition of done item 6.

## Sub-features

- `unr-exit` exit 4, last event `failed` with `error` `unrepairable` and `exit_code` 4, no `completed` event, empty stderr in `--json` mode.
- `unr-message` the message is exactly `repair needs 19 recovery blocks and the post offers 15`, and the `hint` says where the files are kept.
- `unr-fast` the state path is `queued>downloading>failed`; no `repair_planned` event, no `repairing` or `extracting` state. The server was asked for 19 of the post's 121 articles (fewer than half), `tail.bin` (80 articles) for fewer than a quarter of its articles, and for no recovery volume.
- `unr-kept` nothing is published to the output directory and `work/<id>/files` is not empty.
- `unr-text` without `--json` and with the same command, which resumes the kept work directory, stderr has the line `fusenet: repair needs 19 recovery blocks and the post offers 15` and stdout is empty.

## How to get to it (user POV)

- Run `fusenet download post.nzb` on a post that has lost more than its PAR2 data can rebuild. With `--download-only` the job does not look at the damage and exits 4 after fetching everything.

## Driving it with scripts/unrepairable.sh

Preconditions:

- `FIXTURE=dod2-repair PAYLOAD="tail.bin:800000" .claude/skills/verify/scripts/launch.sh --slow 2000000 --missing 0.1@fusenet.test ... --missing 0.15@fusenet.test` (the 15 flags for all 15 articles of `alpha.bin`; `scripts/all.sh` builds them in a loop) succeeded. `alpha.bin` is 150000 bytes, so losing all of it loses 19 slices against the 15 recovery blocks. `PAYLOAD` adds a random 800000-byte `tail.bin` that sorts after the PAR2 files, 80 articles the early stop can be seen not to fetch. `--slow` paces the server so that the job cannot race through the tail before it fails. `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/unrepairable.sh`. It asserts the items above from the events, `$RUN/stats` and the disk, then reruns in text mode. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/unrepairable/` (with `server-stats.txt`) and `unrepairable-text/`.
- **By hand.** `grep '^bodies=' $RUN/stats` stays far below the NZB's segment count (`grep -c '<segment ' $NZB`).

## Gotchas

- Without `--slow` and the tail the job still fails with the same message, but nothing shows that it stopped early; the journey then fails on its `bodies` and `tail.bin` checks. Do not loosen them: relaunch as above.
- 150000 bytes in 8000-byte slices is 19 slices, so the needed count is 19 whatever the article size; the table in `fixtures/README.md` has it. `launch.sh` merges the random `tail.bin`'s hash into `expected.sha256`, though this journey never publishes anything.
- A rerun resumes, and asks the server for the lost articles again, because servers change. That is why the counters are read before the text-mode run.
