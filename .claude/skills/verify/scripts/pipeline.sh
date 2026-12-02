#!/usr/bin/env bash
# Journey: pipeline_depth in the config keeps several requests on each connection, which is
# faster over a slow link and changes nothing else (feature: pipeline).
# Needs a server with a round trip and a post of a few dozen articles:
#   PAYLOAD="big.bin:8000000" scripts/launch.sh --latency-ms 100 --part-size 100000
# Writes evidence/pipeline/ in the run directory.
#
# usage: scripts/pipeline.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin pipeline
"$here/reset.sh" "$RUN"

d=$RUN/evidence/pipeline
mkdir -p "$d"
stat_of() { sed -n "s/^$1=//p" "$RUN/stats"; }
articles=$(ids_of big.bin | wc -l | tr -d ' ')

"$here/capture.sh" pipeline-depth-1 -- "$FUSENET" download --json --download-only --config "$CONFIG" -o "$RUN/out" "$NZB" > /dev/null
sleep 0.3
serial=$(jq -es '.[-1].seconds' "$RUN/evidence/pipeline-depth-1/stdout.txt")
expect "depth 1: exit code is 0" test "$(cat "$RUN/evidence/pipeline-depth-1/exit-code.txt")" = 0
expect "depth 1: the output is byte-identical" sh -c "cd '$RUN/out/post' && shasum -a 256 -c '$RUN/expected.sha256'"
expect "depth 1: the server never held more than one request per session" test "$(stat_of peak_unanswered)" = 1
expect "depth 1: each of the $articles articles was asked for once" test "$(fetched_of big.bin)" = "$articles"
"$here/reset.sh" "$RUN"

deep=$d/config.toml
{ cat "$CONFIG"; echo "pipeline_depth = 4"; } > "$deep"
chmod 600 "$deep"
expect "the deep config sets pipeline_depth = 4" grep -qx 'pipeline_depth = 4' "$deep"
"$here/capture.sh" pipeline-depth-4 -- "$FUSENET" download --json --download-only --config "$deep" -o "$RUN/out" "$NZB" > /dev/null
sleep 0.3
piped=$(jq -es '.[-1].seconds' "$RUN/evidence/pipeline-depth-4/stdout.txt")
expect "depth 4: exit code is 0" test "$(cat "$RUN/evidence/pipeline-depth-4/exit-code.txt")" = 0
expect "depth 4: the output is byte-identical" sh -c "cd '$RUN/out/post' && shasum -a 256 -c '$RUN/expected.sha256'"
expect "depth 4: the server held four requests in one session" test "$(stat_of peak_unanswered)" = 4
expect "depth 4: each article was asked for once more in all, so once in this run" test "$(fetched_of big.bin)" = "$((2 * articles))"
expect "depth 4 ($piped s) took under two thirds of the time of depth 1 ($serial s)" \
  jq -en "$piped < $serial / 1.5"
"$here/reset.sh" "$RUN"

bad=$d/bad.toml
{ cat "$CONFIG"; echo "pipeline_depth = 0"; } > "$bad"
chmod 600 "$bad"
"$FUSENET" config check --config "$bad" > "$d/bad.stdout" 2> "$d/bad.stderr"
echo $? > "$d/bad.exit"
expect "pipeline_depth = 0 is a usage error (exit 2)" test "$(cat "$d/bad.exit")" = 2
expect "and says what the depth must be" grep -q "pipeline depth of 0; it must be 1 to 64" "$d/bad.stderr"
finish
