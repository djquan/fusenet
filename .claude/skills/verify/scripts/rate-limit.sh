#!/usr/bin/env bash
# Journey: --rate holds the download to the limit (feature: rate-limit).
# Needs a fast server and a file of a few megabytes:
#   PAYLOAD="big.bin:4194304" scripts/launch.sh --part-size 524288
# Writes evidence/rate-limit/ in the run directory.
#
# usage: scripts/rate-limit.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin rate-limit
"$here/reset.sh" "$RUN"

d=$RUN/evidence/rate-limit
mkdir -p "$d"
"$here/capture.sh" rate-limit -- "$FUSENET" download --json --download-only --rate 1MiB/s --config "$CONFIG" -o "$RUN/out" "$NZB" > /dev/null
seconds=$(jq -es '.[-1].seconds' "$d/stdout.txt")

expect "exit code is 0" test "$(cat "$d/exit-code.txt")" = 0
expect "the output is byte-identical to what the server was given" \
  sh -c "cd '$RUN/out/post' && shasum -a 256 -c '$RUN/expected.sha256'"
expect "4 MiB at 1 MiB/s took at least 3.3 s (the job says $seconds s)" \
  jq -es '.[-1].seconds >= 3.3' "$d/stdout.txt"
expect "and not more than 8 s" jq -es '.[-1].seconds < 8' "$d/stdout.txt"
"$here/reset.sh" "$RUN"
finish
