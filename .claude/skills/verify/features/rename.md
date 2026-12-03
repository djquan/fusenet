# Rename by hash

A post whose files carry random names is read through its PAR2 data: the index lists each file's real name with a hash of its first 16 KiB, and `fusenet download` matches the downloaded files to it and renames them. This is the plan's definition of done item 3. When the files are RAR volumes, the volumes are renamed first and then unpacked.

## Sub-features

- `ren-events` one `file_renamed` event for each file that is not a PAR2 file, `from` the hex name and `to` the real one, as `mapping.txt` of the fixture pairs them. `fusenet` never reports a pair that `mapping.txt` does not list.
- `ren-bytes` the output holds only the real names with the fixture's hashes, and no hex name.
- `ren-states` plain files: `queued>downloading>verifying>completed` (the rename happens in `verifying`). RAR volumes: `queued>downloading>verifying>extracting>completed`.
- `ren-clean` no PAR2 file is in the output, the work directory is gone, and no article was asked for twice.
- `ren-lost-index` when the index never arrives, the volumes describe the set. The index's hex name says nothing, so the download cannot tell it from payload, but every file the set describes is there, so the job completes with exit 0 and the index's article in `missing`. Nothing can say the lost file was not payload, so a `warning` of kind `uncovered_segments_missing` reports it, `completed` counts its segments in `uncovered_missing_segments`, and a run without `--json` prints the warning once, as a `warning:` line on stderr. No PAR2 file that arrived is free of recovery blocks, and the NZB gives the lost file's size, no larger than the smallest, so the warning calls it the likely PAR2 index: `1 file (1 segment) never arrived and its name gave no clue; every file the PAR2 set describes is complete, no PAR2 index arrived, and the lost file is no larger than the PAR2 files that did, so it was likely the PAR2 index`. Without that evidence it says the lost files were likely PAR2 files, or payload the set does not cover. Only a post where no file's name says PAR2 gets this benefit of the doubt: in a post that names its PAR2 files, a lost file whose name says nothing, such as `README`, fails the job, and so does a lost file whose name says it is payload, such as `extra.nfo`, unless repair rebuilt it. A file repair rebuilds that no lost file's name matches stands in for a lost file whose name says nothing before one whose name says payload, and never for one the NZB lists, every article sized and none left out, at fewer bytes than the file.

## How to get to it (user POV)

- Run `fusenet download post.nzb`. Nothing to configure; the rename is part of the default mode and of `--no-unpack`. `fusenet inspect` shows the hex names as they are in the NZB.

## Driving it with scripts/rename.sh

Preconditions, either of:

- `FIXTURE=dod3-obfuscated .claude/skills/verify/scripts/launch.sh`: `alpha.bin`, `beta.bin`, `gamma.txt` and a PAR2 set of 15 blocks, all under 24-character hex names.
- `FIXTURE=dod3-obfuscated-rar .claude/skills/verify/scripts/launch.sh`: a four-volume stored RAR5 set (three files, one in `sub/`) and its PAR2 set, all under hex names.
- `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/rename.sh`. It checks that every file of the NZB has a hex name, downloads with `--json` and asserts the items above, comparing the events with `$RUN/mapping.txt`. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/rename/`.
- **By hand.** `jq -c 'select(.event == "file_renamed")' $RUN/evidence/rename/stdout.txt` next to `cat $RUN/mapping.txt`.

## Driving it with scripts/rename-lost-index.sh

Preconditions:

- `FIXTURE=dod3-obfuscated .claude/skills/verify/scripts/launch.sh --missing 4.1@fusenet.test` succeeded. File 4 in the byte-order sort is `96f72c4a380183fa56cb8b87`, the index (`post.par2` in `mapping.txt`), one article. `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/rename-lost-index.sh`. It downloads with `--json` and asserts exit 0, the state path `queued>downloading>verifying>completed`, one `segment_missing` event (the index's), `damaged_files` 0 with the article in `missing`, one `uncovered_segments_missing` warning that calls the lost file the likely PAR2 index, `uncovered_missing_segments` 1, and the files under their real names, byte-identical. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/rename-lost-index/`.

## Gotchas

- Only the files that are not PAR2 files are asserted to be renamed. Whether the PAR2 files are renamed too is not part of the contract (they are removed from the output anyway).
- In the RAR fixture `removed` in the `completed` event lists the volumes under their hex names, as they were when they were deleted. The journey does not assert on it.
- `mapping.txt` is copied into `$RUN/` by `launch.sh` (it is not in the served payload).
