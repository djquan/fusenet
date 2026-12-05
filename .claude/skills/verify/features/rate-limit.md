# Rate limit

`--rate 1MiB/s` (or `rate_limit = "1MiB/s"` in the config file; the flag wins) holds the download to that many bytes per second, counted as bytes read from the servers. The engine charges each article the size the NZB lists when it starts it, and corrects the charge with what the article cost on the wire, so the average holds even when the NZB lies. It is held to the nearest article: a job may run one article ahead.

## Sub-features

- `rate-time` a post of 4 MiB at 1 MiB/s takes at least 3.3 s (the first article is free, so a little under 4 s) and, on a server that could deliver it in a fraction of a second, no more than 8 s.
- `rate-bytes` the output is byte-identical.
- `rate-bad` a rate that is not a rate (`--rate fast`) exits 2 with `usage`; covered by [json-and-exit-codes](./json-and-exit-codes.md).
- `rate-bits` a rate in bits (`--rate 100Mbps`, `8Mb/s`, `1Gbit/s`, or `rate_limit` in the config) exits 2 with ``fusenet: --rate: `100Mbps` is megabits; rates are in bytes, so write 12.5MB/s``. Not driven by a script; `crates/fusenet-config/src/units.rs` and the message list cover it.

## How to get to it (user POV)

- `fusenet download --rate 50MB/s ...`. Units are B, KB, MB, GB (powers of 1000) and KiB, MiB, GiB (powers of 1024), each with an optional `/s` or `ps`; a bare number, or a decimal prefix alone (`800k`), is bytes per second. The prefix may be either case, but the `B` must be uppercase: a lowercase `b`, `bit` or `bps` means bits and is refused, because a link speed read as bytes is 8 times the rate meant.

## Driving it with scripts/rate-limit.sh

Preconditions:

- `PAYLOAD="big.bin:4194304" .claude/skills/verify/scripts/launch.sh --part-size 524288` succeeded (a fast server, eight articles) and `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/rate-limit.sh`. It downloads with `--rate 1MiB/s` and asserts the exit code, the hashes and the job's own `seconds` field. Evidence: `$RUN/evidence/rate-limit/`.

## Gotchas

- Do not launch the server with `--slow`: then the server, not the limit, sets the pace and the journey proves nothing.
- A limit above what the link gives changes nothing; the engine tests cover that, this journey does not.
