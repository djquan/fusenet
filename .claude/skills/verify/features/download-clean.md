# Download a clean post

`fusenet download post.nzb` fetches every article of a post whose articles are all on the server and writes the files, byte-identical to what was posted, into `<output>/<nzb name>/`. This is the plan's definition of done item 1, for plain files.

## Sub-features

- `dl-bytes` every file in `<output>/post/` has the SHA-256 of the file the server was given, and no other file is there.
- `dl-json` with `--json`, stdout is one JSON event per line: `job`, `state` queued to downloading, `progress`, `state` downloading to completed, then exactly one `completed` event with `exit_code` 0.
- `dl-text` without `--json`, stdout is one summary line (`Downloaded 3 files (...) in ... to <dir>`) and stderr carries the warnings.
- `dl-counts` the `completed` event's `servers[0].articles_fetched` equals the NZB's segment count, and matches what the server counted.
- `dl-work-cleanup` after success the job's directory under `work/` is gone.

## How to get to it (user POV)

- Run `fusenet download post.nzb --config config.toml -o out`.
- Add `--json` for scripting.
- Run `fusenet download --download-only ...` or `--no-unpack` for the same fetch with different post-processing flags; both are accepted today.

## Driving it with scripts/clean-download.sh

Preconditions:

- `scripts/launch.sh` (plain TCP, default payload) succeeded and `scripts/doctor.sh` is all `ok`. For the same journey over TLS use `launch.sh --tls` and see [tls](./tls.md).

- **Whole journey.** Run `.claude/skills/verify/scripts/clean-download.sh`. It runs `fusenet inspect`, then `fusenet download --json --config $CONFIG -o $RUN/out $NZB`, then asserts every item below and prints `RESULT: pass`. Evidence is in `$RUN/evidence/download-clean/`.
- **`dl-bytes`.** `cd $RUN/out/post && shasum -a 256 -c $RUN/expected.sha256` prints `OK` for `a.bin`, `b.bin`, `c.bin`; `ls $RUN/out/post` lists exactly those three.
- **`dl-json`.** `jq -c .event $RUN/evidence/download-clean/stdout.txt` starts with `"job"` and ends with `"completed"`; `jq -s '.[-1].exit_code'` prints `0`.
- **`dl-text`.** `scripts/reset.sh`, then `scripts/capture.sh download-text -- $FUSENET download --config $CONFIG -o $RUN/out $NZB`. Exit 0; `evidence/download-text/stdout.txt` is one line starting `Downloaded 3 files`; stderr is one line `warning: Unpack was asked for...`.
- **`dl-counts`.** `grep -c '<segment ' $NZB` equals `jq -s '.[-1].servers[0].articles_fetched'` on the stdout file, and equals the growth of `bodies=` in `$RUN/stats` across the download.
- **`dl-work-cleanup`.** `ls $RUN/work` is empty after the run.

## Gotchas

- The default post-processing is `Unpack`, which does not exist yet, so a `warning` event with `kind` `post_processing_unavailable` is expected on every download (stderr in text mode). When M9 ships it disappears; update `clean-download.sh` then.
- The output directory is `-o <dir>/<nzb file name without .nzb>`. A name like `Some.Release{{pw}}.nzb` drops the password part.
- The server's `stats` file refreshes every 100 ms and counts from server start. Sleep, and compare against a before-value, never against an absolute number.
- A second download of the same NZB into the same run fails with exit 2 (`output_exists`) once the first has finished, until `scripts/reset.sh`; that is the product's behaviour, not a harness fault. After a *failed* or interrupted first run the same command resumes instead, see [resume](./resume.md).
- The payload is random bytes. The test does not exercise yEnc edge cases such as escaped critical characters at line ends, because random data rarely hits all of them.
