# Download a clean post

`fusenet download post.nzb` fetches every article of a post whose articles are all on the server and writes the files, byte-identical to what was posted, into `<output>/<nzb name>/`. This is the plan's definition of done item 1, for plain files. The post here has no PAR2 data and no archive, so the default mode only verifies: there is nothing to repair, rename or unpack. Those are [repair](./repair.md), [rename](./rename.md) and [extract](./extract.md).

## Sub-features

- `dl-bytes` every file in `<output>/post/` has the SHA-256 of the file the server was given, and no other file is there.
- `dl-json` with `--json`, stdout is one JSON event per line: `job`, the states `queued>downloading>verifying>completed`, `progress`, then exactly one `completed` event with `exit_code` 0. There is no `warning` event, and `damaged_files` is 0, `repair` is `null`, `extracted_files` is 0 and `removed` and `skipped` are empty.
- `dl-text` without `--json`, stdout is one summary line (`Downloaded 3 files (...) in ... to <dir>`) and stderr is the one line `downloaded; verifying` (a terminal shows a progress bar instead).
- `dl-counts` the `completed` event's `servers[0].articles_fetched` equals the NZB's segment count, and matches what the server counted.
- `dl-work-cleanup` after success the job's directory under `work/` is gone.

## How to get to it (user POV)

- Run `fusenet download post.nzb --config config.toml -o out`.
- Add `--json` for scripting.
- Run `fusenet download --download-only ...` to fetch and stop, or `--no-unpack` to verify and repair but leave archives packed. [rate-limit](./rate-limit.md) and [extract](./extract.md) drive `--download-only`.

## Driving it with scripts/clean-download.sh

Preconditions:

- `scripts/launch.sh` (plain TCP, default payload) succeeded and `scripts/doctor.sh` is all `ok`. For the same journey over TLS use `launch.sh --tls` and see [tls](./tls.md).

- **Whole journey.** Run `.claude/skills/verify/scripts/clean-download.sh`. It runs `fusenet inspect`, then `fusenet download --json --config $CONFIG -o $RUN/out $NZB`, asserts the JSON items below, then runs the download again in text mode, and prints `RESULT: pass`. Evidence is in `$RUN/evidence/download-clean/` and `$RUN/evidence/download-text/`.
- **`dl-bytes`.** `cd $RUN/out/post && shasum -a 256 -c $RUN/expected.sha256` prints `OK` for `a.bin`, `b.bin`, `c.bin`; `ls $RUN/out/post` lists exactly those three.
- **`dl-json`.** `jq -c .event $RUN/evidence/download-clean/stdout.txt` starts with `"job"` and ends with `"completed"`; `jq -s '.[-1].exit_code'` prints `0`.
- **`dl-text`.** `scripts/reset.sh`, then `scripts/capture.sh download-text -- $FUSENET download --config $CONFIG -o $RUN/out $NZB`. Exit 0; `evidence/download-text/stdout.txt` is one line starting `Downloaded 3 files`; stderr is the one line `downloaded; verifying`.
- **`dl-counts`.** `grep -c '<segment ' $NZB` equals `jq -s '.[-1].servers[0].articles_fetched'` on the stdout file, and equals the growth of `bodies=` in `$RUN/stats` across the download.
- **`dl-work-cleanup`.** `ls $RUN/work` is empty after the run.

## Gotchas

- The default mode verifies a post that has no PAR2 data against nothing, so the state `verifying` is entered and left at once. A post with PAR2 files verifies against them, see [repair](./repair.md).
- The output directory is `-o <dir>/<nzb file name without .nzb>`. A name like `Some.Release{{pw}}.nzb` drops the password part.
- The server's `stats` file refreshes every 100 ms and counts from server start. Sleep, and compare against a before-value, never against an absolute number.
- A second download of the same NZB into the same run fails with exit 2 (`output_exists`) once the first has finished, until `scripts/reset.sh`; that is the product's behaviour, not a harness fault. After a *failed* or interrupted first run the same command resumes instead, see [resume](./resume.md).
- The payload is random bytes. The test does not exercise yEnc edge cases such as escaped critical characters at line ends, because random data rarely hits all of them.
