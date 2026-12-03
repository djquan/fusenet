# Inspect an NZB

`fusenet inspect post.nzb` parses an NZB and prints a summary without touching the network: title, category, password count, groups, a per-file table, totals and warnings.

## Sub-features

- `inspect-summary` the table lists each file with its kind, segment count, bytes, gaps and name, and totals agree with the file. A PAR2 volume named `name.vol-NN.par2`, with no block count, is `par2-volume (blocks unknown)`, and the totals say `par2 recovery blocks: N, plus M volumes whose names do not say how many blocks`, or `par2 recovery blocks: unknown, in M volumes whose names do not say how many blocks` when no name gives a count (`scripts/uncounted.sh` asserts the table and the second form).
- `inspect-password` a `{{password}}` in the NZB file name is counted in `passwords:` and never printed.
- `inspect-errors` an unreadable or malformed file exits 2 with one line on stderr and nothing on stdout.

## How to get to it (user POV)

- Run `fusenet inspect post.nzb`.

## Driving it with the fusenet binary

Preconditions:

- A launched run (any flags). `$NZB` is the NZB the test server wrote; `fixtures/nzb/` holds hand-written ones.

- **Summary.** `scripts/capture.sh inspect -- $FUSENET inspect $NZB`. Exit 0. stdout has `files: 3`, `segments: 6`, `par2 recovery blocks: 0`, `unlisted segments: 0`, `warnings: none`, and a table row per payload file (`a.bin`, `b.bin`, `c.bin`) whose `segments` column sums to 6. `scripts/clean-download.sh` asserts the exit code and `unlisted segments: 0` on every run.
- **Password masking.** `scripts/capture.sh inspect-password -- $FUSENET inspect 'fixtures/nzb/filename-password/Some.Release{{s3cret}}.nzb'`. Exit 0, stdout contains `passwords: 1`, and `grep -c s3cret` on stdout and stderr prints `0`.
- **Malformed file.** `scripts/capture.sh inspect-truncated -- $FUSENET inspect fixtures/nzb/truncated/input.nzb`. Exit 2, stdout empty, stderr one line starting `fusenet: cannot parse`. A path that does not exist exits 2 with `cannot read`.

## Gotchas

- `inspect` never contacts a server, so it proves parsing only. It says nothing about whether the articles download.
- The `bytes` column is the sum of the NZB's `bytes` attributes, which the test server estimates (decoded size plus about 1.6 percent). It is larger than the files on disk by design.
- A segment whose `bytes` is missing, not a decimal, zero or above 33554432 (32 MiB, twice the largest decoded article the engine accepts) is kept, never dropped: `bytes` counts it at the median size of its file's other segments, or 768000 when none lists one, and `warnings:` has a `kept with an estimated size, invalid bytes` line for it. `fusenet download` fetches it like any other article and reports one `nzb_repaired` warning for all such items. `fixtures/nzb/bad-number-and-bytes` has three.
- `gaps` and `unlisted segments:` count the segment numbers the NZB leaves out: holes in its numbering, and numbers up to the `(1/N)` total a subject gives. `inspect` cannot tell whether those exist. Some posters' subjects overstate N. `fusenet download` does not count a segment past a file's last listed one as missing once an article ends where the file's yEnc `size` ends.
- Run these from the repo root; the fixture paths are relative.
