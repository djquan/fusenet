# Unpack while downloading

`fusenet download` starts unpacking a RAR set when its first volume is whole, and reads each later volume as it arrives, so that on a real link the unpacking happens inside the download instead of after it. What it makes is used only if nothing says it could differ from unpacking after the download: every article of every volume came, PAR2 found no volume damaged, every checksum of the archive passed, the set is the one post-processing finds, and no unpacked name collides with a downloaded file. Otherwise it is thrown away and the set is unpacked after the download, as it always was. `--no-direct-unpack` turns it off, and `--no-unpack` and `--download-only` never do it.

## Sub-features

- `du-early` with a slow server, the staging directory of the job (`work/<id>/extracted/.partial/`) has a file in it while `fusenet` still runs, and the server has not yet been asked for every article of the last volume.
- `du-events` `direct_unpack_started` names the first volume and comes before the `downloading>verifying` state event; the last `progress` line before it says `downloading` with `bytes_done < bytes_total`; there is no `direct_unpack_discarded`.
- `du-same` the output holds exactly the files the fixture lists, byte-identical, and `completed` says `direct_unpack: true` with the right `extracted_files`.
- `du-off` with `--no-direct-unpack` there is no `direct_unpack_*` event, `direct_unpack` is false and the files are the same.
- `du-damaged` with one article of a volume missing, the output is still right: PAR2 repairs the volume, `completed` says `direct_unpack: false`, and an early unpack that began was discarded as `damaged_volume`.

## How to get to it (user POV)

- Nothing to do: `fusenet download post.nzb` does it for a post whose NZB names show exactly one RAR set of two or more volumes (`x.part01.rar`, or `x.rar` with `x.r00`). A post with obfuscated names, more than one archive, or a set whose volumes lose articles is unpacked after the download.
- With the text output, stderr says `unpacking <volume> while it downloads`, and `Unpacked N files (...) while downloading; the last of it took S s`.

## Driving it with scripts/direct-unpack.sh and scripts/direct-unpack-damaged.sh

Preconditions:

- `FIXTURE=dod4-stored-multivolume .claude/skills/verify/scripts/launch.sh --slow 40000`: four stored RAR5 volumes in 26 articles of 10000 bytes and the PAR2 index (27 in all), four connections of 40 kB/s each, so the job takes about two seconds. For the damaged journey add `--missing 3.3@fusenet.test`, the third article of `archive.part3.rar`. `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `scripts/direct-unpack.sh` starts the download in the background with an empty `PATH`, watches `work/*/extracted/.partial/` from outside, takes the server's counters when the first file shows, and then checks the events and the output. It repeats the download with `--no-direct-unpack`. Evidence: `$RUN/evidence/direct-unpack/` (with `server-stats-while-unpacking.txt` and `while-unpacking.txt`) and `direct-unpack-off/`. `scripts/direct-unpack-damaged.sh` runs the damaged post; evidence in `$RUN/evidence/direct-unpack-damaged/`.
- **By hand.** Run the download in one shell, and in another `ls $RUN/work/*/extracted/.partial` until a file shows, then `grep -c '^body ' $RUN/stats` against the 27 articles of the post.

## Gotchas

- The server counts a request when it arrives, so with four connections up to four articles are always asked for and not yet delivered. The journey therefore compares with the last volume's five articles, none of which has been asked for when the first volume is unpacked, not with the last article.
- The staging file appears when the first entry begins, which is when volume 0 has been read, not when data was written to it: entries are buffered and written when they end.
- The journey is timing-based by design (a slow server, a poll every 10 ms) and is meant to have a wide margin: the first volume is whole after about 0.4 s and the last after about 1.6 s.
