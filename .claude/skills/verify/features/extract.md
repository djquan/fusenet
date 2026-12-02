# Extract RAR archives

`fusenet download` unpacks RAR archives itself (RAR5 and RAR4, stored and compressed, solid, multi-volume) after the files verified. It needs no `unrar`, `rar` or `7z`. The volumes and the PAR2 files are removed unless `--keep`. This covers the plan's definition of done items 4 and 9.

## Sub-features

- `ext-bytes` the output holds exactly the files the fixture's `expected.sha256` lists, with their hashes, and no `.rar` or `.par2` file. `completed` reports `extracted_files` and `extracted_bytes` equal to what is on disk.
- `ext-states` `queued>downloading>verifying>extracting>completed`, exit 0, empty stderr.
- `ext-no-tools` all of the above with `PATH` set to an empty directory, so no external tool can be found. The journey checks that `unrar`, `rar`, `7z` and `par2` are not found under that `PATH`.
- `ext-accounting` every file the server was given is either in `removed` or in `skipped` (a recovery volume left on the server), and the server counted exactly the articles of the files that are not recovery volumes: none of the volumes was asked for, because nothing was damaged.
- `ext-keep` with `--keep` the output holds the unpacked files and everything that was downloaded (the archive volumes and the PAR2 index, byte-identical to what was served).
- `ext-no-unpack` with `--no-unpack` the output holds the archive volumes and nothing else, `extracted_files` is 0, and the states are `queued>downloading>verifying>completed`.
- `ext-download-only` with `--download-only` the output holds every file the server was given, volumes included, and the states are `queued>downloading>completed`.

## How to get to it (user POV)

- Run `fusenet download post.nzb`. Add `--keep`, `--no-unpack` or `--download-only` to stop earlier or keep more. A password goes in `--password`, see [password](./password.md). Archives inside archives are not unpacked, and a 7z or zip is left packed, see [passthrough](./passthrough.md).

## Driving it with scripts/extract.sh

Preconditions, any of:

- `FIXTURE=dod4-stored-multivolume .claude/skills/verify/scripts/launch.sh`: four stored RAR5 volumes holding `movie.bin`, `readme.txt` and `sub/extra.bin`, and a PAR2 set of 15 blocks.
- `FIXTURE=dod9-rar5-compressed .claude/skills/verify/scripts/launch.sh`: three compressed RAR5 volumes of `story.txt` and `notes.txt`, and a PAR2 set of 7 blocks.
- `FIXTURE=dod9-rar4-solid .claude/skills/verify/scripts/launch.sh`: the same files as a solid RAR4 set.
- `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/extract.sh`. It runs four downloads of the same post, each with `PATH` set to an empty directory (`$RUN/empty-path`): the default one and then `--keep`, `--no-unpack` and `--download-only`, resetting between them, and asserts every item above. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/extract/` (with `server-stats.txt`), `extract-keep/`, `extract-no-unpack/`, `extract-download-only/`.
- **By hand.** `scripts/capture.sh extract -- /usr/bin/env PATH=/var/empty $FUSENET download --json --config $CONFIG -o $RUN/out $NZB`.

## Gotchas

- The hashes in `expected.sha256` are those of the files `unrar` extracts from the fixtures, which are the files that went in.
- The fixtures have 15 or 7 recovery blocks and no damage, so the recovery volumes stay on the server: `skipped` in `completed` lists them.
- `fixtures/e2e/nested-archive` (an RAR that holds an RAR) is not driven: the inner archive is left as a file, which is the contract.
- `progress` events carry `stage_fraction` while a stage runs. These fixtures finish each stage within one 250 ms progress tick, so no event here has it and the journey does not assert on it.
