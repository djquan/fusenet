#!/usr/bin/env bash
# Journey: resume after Ctrl-C without fetching again what was written (feature: resume).
# Needs a slow run with a file that takes seconds to serve:
#   PAYLOAD="big.bin:6000000" scripts/launch.sh --slow 800000 --part-size 100000
# Writes evidence/resume/ in the run directory.
#
# usage: scripts/resume.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin resume
"$here/reset.sh" "$RUN"

d=$RUN/evidence/resume
mkdir -p "$d"
segments=$(grep -c '<segment ' "$NZB")
bodies() { sed -n 's/^bodies=//p' "$RUN/stats"; }

# First run: interrupt it once a few megabytes are on disk.
"$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" > "$d/first-stdout.txt" 2> "$d/first-stderr.txt" &
pid=$!
for _ in $(seq 200); do
  jq -es 'any(.[]; .event == "progress" and .bytes_done > 1500000)' "$d/first-stdout.txt" 2> /dev/null | grep -q true && break
  kill -0 "$pid" 2> /dev/null || break
  sleep 0.1
done
kill -INT "$pid"
wait "$pid"
echo $? > "$d/first-exit-code.txt"
stats_idle
cp "$RUN/stats" "$d/stats-after-first.txt"
first_bodies=$(bodies)
expect "the first run was interrupted (exit 130)" test "$(cat "$d/first-exit-code.txt")" = 130
expect "the first run fetched some but not all of the $segments articles" \
  sh -c "[ $first_bodies -gt 0 ] && [ $first_bodies -lt $segments ]"
expect "the journal and the partial file are in the work directory" \
  sh -c "[ -s '$RUN'/work/*/journal ] && [ -f '$RUN'/work/*/partial/file-0 ]"

# Second run: the same command.
printf '%q ' "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" > "$d/command.txt"
"$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" > "$d/stdout.txt" 2> "$d/stderr.txt"
echo $? > "$d/exit-code.txt"
stats_idle
cp "$RUN/stats" "$d/stats-after-second.txt"
kept=$(jq -es '[.[] | select(.event == "resumed") | .segments] | first // 0' "$d/stdout.txt")
fetched_again=$(( $(bodies) - first_bodies ))

expect "the same command exits 0" exit_is "$d" 0
expect_path "$d/stdout.txt" "queued>downloading>verifying>completed" "second run"
expect "the second run verified the whole file: nothing damaged, nothing repaired" \
  jq -es '.[-1] | .damaged_files == 0 and .repair == null and (.missing | length) == 0' "$d/stdout.txt"
expect "it reports resumed with at least 10 segments kept" test "$kept" -ge 10
expect "the completed event repeats the number it resumed" \
  jq -es --argjson kept "$kept" '.[-1] | .event == "completed" and .resumed_segments == $kept' "$d/stdout.txt"
expect "every article is kept or fetched by the second run: $kept kept + $fetched_again fetched = $segments" \
  test $((kept + fetched_again)) -eq "$segments"
expect "the output is byte-identical to what the server was given" \
  sh -c "cd '$RUN/out/post' && shasum -a 256 -c '$RUN/expected.sha256'"
expect "the work directory is gone" sh -c "[ -z \"\$(ls -A '$RUN/work')\" ]"
"$here/reset.sh" "$RUN"
finish
