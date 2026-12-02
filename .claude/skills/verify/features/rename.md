# Rename by hash

A post whose files carry random names is read through its PAR2 data: the index lists each file's real name with a hash of its first 16 KiB, and `fusenet download` matches the downloaded files to it and renames them. This is the plan's definition of done item 3. When the files are RAR volumes, the volumes are renamed first and then unpacked.

## Sub-features

- `ren-events` one `file_renamed` event for each file that is not a PAR2 file, `from` the hex name and `to` the real one, as `mapping.txt` of the fixture pairs them. `fusenet` never reports a pair that `mapping.txt` does not list.
- `ren-bytes` the output holds only the real names with the fixture's hashes, and no hex name.
- `ren-states` plain files: `queued>downloading>verifying>completed` (the rename happens in `verifying`). RAR volumes: `queued>downloading>verifying>extracting>completed`.
- `ren-clean` no PAR2 file is in the output, the work directory is gone, and no article was asked for twice.

## How to get to it (user POV)

- Run `fusenet download post.nzb`. Nothing to configure; the rename is part of the default mode and of `--no-unpack`. `fusenet inspect` shows the hex names as they are in the NZB.

## Driving it with scripts/rename.sh

Preconditions, either of:

- `FIXTURE=dod3-obfuscated .claude/skills/verify/scripts/launch.sh`: `alpha.bin`, `beta.bin`, `gamma.txt` and a PAR2 set of 15 blocks, all under 24-character hex names.
- `FIXTURE=dod3-obfuscated-rar .claude/skills/verify/scripts/launch.sh`: a four-volume stored RAR5 set (three files, one in `sub/`) and its PAR2 set, all under hex names.
- `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/rename.sh`. It checks that every file of the NZB has a hex name, downloads with `--json` and asserts the items above, comparing the events with `$RUN/mapping.txt`. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/rename/`.
- **By hand.** `jq -c 'select(.event == "file_renamed")' $RUN/evidence/rename/stdout.txt` next to `cat $RUN/mapping.txt`.

## Gotchas

- Only the files that are not PAR2 files are asserted to be renamed. Whether the PAR2 files are renamed too is not part of the contract (they are removed from the output anyway).
- In the RAR fixture `removed` in the `completed` event lists the volumes under their hex names, as they were when they were deleted. The journey does not assert on it.
- `mapping.txt` is copied into `$RUN/` by `launch.sh` (it is not in the served payload).
