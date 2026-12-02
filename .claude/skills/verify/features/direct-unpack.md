# Unpack while downloading

`fusenet download` starts unpacking a RAR set when its first volume is whole, and reads each later volume as it arrives, so that on a real link the unpacking happens inside the download instead of after it. A post with several sets has each unpacked this way, one at a time, in the order their volumes arrive. What a set makes is used only if nothing says it could differ from unpacking that set after the download: every article of every volume came, PAR2 found no volume damaged, every checksum of the archive passed, the set is one post-processing finds, and no unpacked path collides with a downloaded file or with an earlier set's. Each set is judged on its own: a set that is not used is thrown away and unpacked after the download, as it always was, beside the sets that are. `--no-direct-unpack` turns it off, and `--no-unpack` and `--download-only` never do it.

## Sub-features

- `du-early` with a slow server, the staging directory of the job (`work/<id>/extracted/.partial/`) has a file in it while `fusenet` still runs, and the server has not yet been asked for every article of the last volume.
- `du-events` `direct_unpack_started` names the first volume and comes before the `downloading>verifying` state event; the last `progress` line before it says `downloading` with `bytes_done < bytes_total`; there is no `direct_unpack_discarded`.
- `du-same` the output holds exactly the files the fixture lists, byte-identical, and `completed` says `direct_unpack: true` with the right `extracted_files`.
- `du-off` with `--no-direct-unpack` there is no `direct_unpack_*` event, `direct_unpack` is false and the files are the same.
- `du-damaged` with one article of a volume missing, the output is still right: PAR2 repairs the volume, `completed` says `direct_unpack: false`, and an early unpack that began was discarded as `damaged_volume`.
- `du-sets` a post of two sets has both unpacked before its last volume arrives (each set's directory, `work/<id>/early-0/` and `early-1/`, has a file while `fusenet` runs and the server has not been asked for every article of the set's last volume); there are two `direct_unpack_started` events before the `downloading>verifying` state event, and the output is both sets' files.
- `du-sets-damaged` with one article of one set's volume missing, only that set is discarded (`direct_unpack_discarded` names its first volume, reason `damaged_volume`), the other set's early output is used (`completed` says `direct_unpack: true`), and the output is right.
- `du-obfuscated` with random file names and a PAR2 index among the first files, `direct_unpack_started` names the set by the name PAR2 gives it and comes before the end of the download, and `completed` says `direct_unpack: true`.
- `du-obfuscated-damaged` the same post with an article of a volume missing is repaired and unpacked after the download, and whatever early unpack began is discarded.

## How to get to it (user POV)

- Nothing to do: `fusenet download post.nzb` does it for a post whose NZB names show RAR sets (`x.part01.rar`, or `x.rar` with `x.r00`): one set of two or more volumes, or several sets (a single volume counts when another set comes with it), at most eight. For a post whose NZB names show none, the first PAR2 file that finishes (by its `.par2` name, or by its first bytes when the name has no extension) says which files are volumes of which sets, matched by length and first 16 KiB; the volumes that finished before it are matched when it arrives. A set whose volumes lose articles, a volume PAR2 cannot tell from another file, and an obfuscated post with no PAR2 data are unpacked after the download.
- With the text output, stderr says `unpacking <volume> while it downloads` for each set, `what was unpacked of <volume> while downloading is not used (...)` for a set it throws away, and `Unpacked N files (...) while downloading; the last of it took S s` when at least one set's files were made early.

## Driving it with scripts/direct-unpack.sh and the others

Preconditions:

- `FIXTURE=dod4-stored-multivolume .claude/skills/verify/scripts/launch.sh --slow 40000`: four stored RAR5 volumes in 26 articles of 10000 bytes and the PAR2 index (27 in all), four connections of 40 kB/s each, so the job takes about two seconds. For the damaged journey add `--missing 3.3@fusenet.test`, the third article of `archive.part3.rar`. `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `scripts/direct-unpack.sh` starts the download in the background with an empty `PATH`, watches `work/*/early-0/.partial/` from outside, takes the server's counters when the first file shows, and then checks the events and the output. It repeats the download with `--no-direct-unpack`. Evidence: `$RUN/evidence/direct-unpack/` (with `server-stats-while-unpacking.txt` and `while-unpacking.txt`) and `direct-unpack-off/`. `scripts/direct-unpack-damaged.sh` runs the damaged post; evidence in `$RUN/evidence/direct-unpack-damaged/`. `scripts/direct-unpack-sets.sh` and `scripts/direct-unpack-sets-damaged.sh` run a post of two sets (launch with `ALSO_FIXTURE=dod9-rar5-compressed`, three more volumes named `subs.part01.rar` to `subs.part03.rar`), the second with `--missing 3.3@fusenet.test`; `scripts/direct-unpack-obfuscated.sh` and `scripts/direct-unpack-obfuscated-damaged.sh` run `dod3-obfuscated-rar`, the second with `--missing 2.3@fusenet.test`.
- **By hand.** Run the download in one shell, and in another `ls $RUN/work/*/early-0/.partial` until a file shows, then `grep -c '^body ' $RUN/stats` against the 27 articles of the post.

## Gotchas

- Each set unpacks into `work/<id>/early-<n>/`, `n` being the set's place among the post's sets by base name, so two sets that make a file of one name never write the same path. `extracted/` is where the unpacking after the download works, and only that.
- Sets are unpacked one at a time. A set whose volume comes last in the NZB holds the unpacker while it waits, so a later set can start only when it is done or the download ends.
- The obfuscated journeys depend on the order the server lists the files, which is the order of their names: the PAR2 index of `dod3-obfuscated-rar` has the name that sorts first. A post whose PAR2 data comes last is still unpacked right, but nothing can be unpacked early before the data arrives.
- Not driven by a journey: the disk guard (the unpacker stops and is discarded when the disk has less free than the rest of the download needs and 64 MiB over). `crates/fusenet/tests/direct.rs` drives it on a real RAM disk on macOS.
- The server counts a request when it arrives, so with four connections up to four articles are always asked for and not yet delivered. The journey therefore compares with the last volume's five articles, none of which has been asked for when the first volume is unpacked, not with the last article.
- The staging file appears when the first entry begins, which is when volume 0 has been read, not when data was written to it: entries are buffered and written when they end.
- The journey is timing-based by design (a slow server, a poll every 10 ms) and is meant to have a wide margin: the first volume is whole after about 0.4 s and the last after about 1.6 s.
