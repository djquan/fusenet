# Pipelining

`pipeline_depth = N` on a server in the config file keeps up to N `BODY` requests outstanding on each of its connections (RFC 3977 section 3.5) instead of one. Over a link with a round trip, the connection no longer waits a round trip per article. The default is 1; the range is 1 to 64. The depth costs no memory: a connection reads one answer at a time, through the same small buffer.

## Sub-features

- `pipeline-bytes` at depth 1 and at depth 4 the output is byte-identical.
- `pipeline-depth` the server held exactly one request per session at depth 1 and four at depth 4 (`peak_unanswered` in `$RUN/stats`).
- `pipeline-once` each article is asked for once at either depth.
- `pipeline-time` over a 100 ms round trip, depth 4 takes under half the time depth 1 takes (about 0.37 of it when measured: login and startup cost the same at either depth).
- `pipeline-bad` `pipeline_depth = 0` makes `config check` exit 2 and say the depth must be 1 to 64.

## How to get to it (user POV)

- Add `pipeline_depth = 4` under a `[[server]]` entry in the config file. There is no flag.

## Driving it with scripts/pipeline.sh

Preconditions:

- `PAYLOAD="big.bin:8000000" .claude/skills/verify/scripts/launch.sh --latency-ms 100 --part-size 100000` succeeded (80 articles, each answered no sooner than 100 ms after its request arrived) and `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/pipeline.sh`. It downloads with the launch config, then with a copy that adds `pipeline_depth = 4`, and asserts the exit codes, hashes, the server's counters and the job's own `seconds` field. Evidence: `$RUN/evidence/pipeline/`, `$RUN/evidence/pipeline-depth-1/` and `$RUN/evidence/pipeline-depth-4/`.

## Gotchas

- Without `--latency-ms` the server answers at once and depth makes no difference to time; the journey's timing assertion then proves nothing.
- The time bound is a half, not a quarter: login, the NZB and the writer cost the same at either depth, and the latency applies to `AUTHINFO` too.
- Faults in the middle of a pipeline (drops, missing articles, stalls, cancel, resume, backoff) are covered by `crates/fusenet/tests/pipeline.rs` and the fault matrix at depth 4, not here.
