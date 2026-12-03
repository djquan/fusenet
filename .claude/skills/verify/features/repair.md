# Repair from PAR2

`fusenet download` checks every file against the post's PAR2 data. When articles are missing or damaged it plans the repair, fetches only as many recovery blocks as the damage needs, rebuilds the lost slices, and publishes the repaired files under their original names. The PAR2 files are not in the output. This is the plan's definition of done item 2. `--no-unpack` repairs too. `--download-only` does not: it fetches everything and exits 4 when articles are missing.

## Sub-features

- `rep-exit` a post with two missing articles exits 0 and ends with one `completed` event whose `damaged_files` is 2 and whose `repair.slices_rebuilt` is 4.
- `rep-plan` one `repair_planned` event says 4 blocks needed and 15 on offer, and the job passes through the `repairing` state: `queued>downloading>verifying>downloading>verifying>repairing>completed`.
- `rep-bytes` the output holds `alpha.bin`, `beta.bin` and `gamma.txt`, byte-identical to the fixture's `expected.sha256`, and no PAR2 file.
- `rep-on-demand` the server's own counters show that only `post.vol03+4.par2` (4 blocks, exactly the 4 that are short) was fetched, once per article. The other three volumes have no `body` line at all. The index `post.par2` was fetched once, and the two missing articles were asked for once each, not retried.
- `rep-report` `completed` lists `post.par2` and `post.vol03+4.par2` as `removed` and the three volumes it never fetched as `skipped`, with their block counts.
- `rep-lost-index` a post whose PAR2 index never arrives is still verified and repaired. Every recovery volume carries the packets that describe the set, so the job fetches the smallest skipped volume in the index's place (`verifying>downloading`), verifies, and repairs as usual; the stand-in's blocks count toward the repair. If that volume does not come either, the next smallest stands in. Only when no volume is left do the articles alone vouch for the files. Subjects that promise more articles than the NZB lists do not fail the job: a file whose last article ends where its yEnc `size` ends has no segment past it.
- `rep-uncounted` volumes named `name.vol-NN.par2`, which give no block count, are volumes, not indexes. A post that names no index has its smallest volume fetched with the payload in the index's place, and the others are skipped. A volume whose name gives no count offers as many blocks as its NZB size allows until it is read, which can be one more than it holds; a round that falls short asks for more. `skipped` gives such a volume `recovery_blocks: null`, and the text summary counts such volumes beside the blocks the other names give, as `inspect` does.
- `rep-text` without `--json`, stdout says `Downloaded 3 files`, `2 files of the post did not verify; repair rebuilt 4 slices` and `Left 3 PAR2 recovery volumes (11 blocks) on the server`; stderr says `repair needs 4 recovery blocks; the post offers 15`, `fetching PAR2 recovery volumes` and `repairing`.

## How to get to it (user POV)

- Run `fusenet download post.nzb --config config.toml -o out`. Repair is part of the default mode.
- Add `--keep` to keep the PAR2 files that were downloaded.

## Driving it with scripts/repair.sh

Preconditions:

- `FIXTURE=dod2-repair .claude/skills/verify/scripts/launch.sh --missing 0.3@fusenet.test --missing 1.2@fusenet.test` succeeded. `FIXTURE` serves `fixtures/e2e/dod2-repair/` (three payload files and a PAR2 set of 15 blocks in 8000-byte slices) cut into 10000-byte articles. The server answers `430` for article 3 of `alpha.bin` and article 2 of `beta.bin`, which damages four slices. `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/repair.sh`. It downloads with `--json`, asserts every item above from the events, the disk and `$RUN/stats`, then downloads again in text mode. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/repair/` (with `server-stats.txt`) and `$RUN/evidence/repair-text/`.
- **By hand.** `scripts/capture.sh repair -- $FUSENET download --json --config $CONFIG -o $RUN/out $NZB`, then `jq -c 'select(.event == "repair_planned" or .event == "state")' $RUN/evidence/repair/stdout.txt` and `grep -c '^body ' $RUN/stats` (30: 25 payload articles, the index, 4 volume articles).

## Driving it with scripts/lost-index.sh

Preconditions:

- `FIXTURE=dod4-stored-multivolume .claude/skills/verify/scripts/launch.sh --missing 0.1@fusenet.test --missing 2.3@fusenet.test` succeeded. The server answers `430` for the one article of `archive.par2`, the index, and for article 3 of `archive.part2.rar`, which damages two slices. `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/lost-index.sh`. It writes `$RUN/overstated.nzb`, the NZB with every subject's `(1/N)` raised by 3, runs `inspect` on it, then downloads it with `--json`. It asserts exit 0; two `segment_missing` events (the index and the payload article); the state path `queued>downloading>verifying>downloading>verifying>downloading>verifying>repairing>extracting>completed`, where the first trip back fetches `archive.vol00+1.par2` in the index's place and the second fetches `archive.vol01+2.par2` for the block repair still lacks; `repair_planned` with 2 needed and 15 on offer; `unlisted_segments` 3 (the index's); 2 slices rebuilt; the 4- and 8-block volumes never asked for; and the unpacked files byte-identical to `expected.sha256`. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/lost-index-inspect/` and `$RUN/evidence/lost-index/`.

## Driving it with scripts/uncounted.sh

Preconditions:

- `FIXTURE=dod2-repair .claude/skills/verify/scripts/launch.sh --missing 0.3@fusenet.test` succeeded. The server answers `430` for article 3 of `alpha.bin`, which damages two slices. `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/uncounted.sh`. It writes `$RUN/uncounted.nzb`, the NZB without `post.par2` and with the volumes renamed `post.vol-01.par2` to `post.vol-04.par2` in order of size, runs `inspect` on it, downloads it with `--json`, then again in text mode. It asserts that inspect calls the four volumes `par2-volume (blocks unknown)` and none the index; exit 0; the state path `queued>downloading>verifying>downloading>verifying>repairing>completed`; `repair_planned` with 2 needed and 16 on offer (vol-01's 1, then at most 2, 4 and 9 by the others' encoded sizes); 2 slices rebuilt; vol-03 and vol-04 skipped with `recovery_blocks` null and never asked for; vol-01 and vol-02 fetched once each; and the files byte-identical to `expected.sha256`. Text mode prints `Left 2 PAR2 recovery volumes (2 volumes whose names do not say how many blocks) on the server; nothing needed them`. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/uncounted-inspect/`, `$RUN/evidence/uncounted/` and `$RUN/evidence/uncounted-text/`.

## Gotchas

- Message-ids are `<file index>.<part>@fusenet.test`: the index is the file's position in the byte-order sort of the payload directory (`alpha.bin` 0, `beta.bin` 1, `gamma.txt` 2, then the PAR2 files), the part is 1-based. `segment_missing` events number file and segment 0-based, so `0.3` is `"file":0,"segment":2`. The scripts compute ids with `ids_of`, never by hand.
- The damage table (which articles lose which slices) is in `fixtures/README.md` and holds only for 10000-byte articles; `launch.sh` defaults to that when `FIXTURE` is set.
- Without the two `--missing` flags there is no damage: the journey fails on its `segment_missing` and `repair_planned` checks, which is the harness telling you the precondition is unmet. Do not edit them.
- Not driven here: damage that needs two volumes (the in-process test `dod2_damage_beyond_the_first_volume_takes_more_than_one` does it), corrupt or bad-CRC articles (the test server's `corrupt` and `bad_crc` faults have no flag in `serve`), a repair interrupted by `kill -9` (the `kill_*` tests do it).
