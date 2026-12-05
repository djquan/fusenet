#!/usr/bin/env bash
# Journey: Ctrl-C (SIGINT) mid-download stops cleanly with exit 130 and the same command
# resumes (features: interrupt, resume).
# Needs a slow run with a file that takes seconds to serve:
#   PAYLOAD="big.bin:6000000" scripts/launch.sh --slow 800000 --part-size 100000
# Writes evidence/interrupt/ in the run directory.
#
# usage: scripts/interrupt.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin interrupt
"$here/reset.sh" "$RUN"

d=$RUN/evidence/interrupt
mkdir -p "$d"
segments=$(grep -c '<segment ' "$NZB")
printf '%q ' "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" > "$d/command.txt"
"$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" > "$d/stdout.txt" 2> "$d/stderr.txt" &
pid=$!

moved=no
for _ in $(seq 150); do
  if jq -es 'any(.[]; .event == "progress" and .bytes_done > 200000)' "$d/stdout.txt" 2> /dev/null | grep -q true; then
    moved=yes
    break
  fi
  kill -0 "$pid" 2> /dev/null || break
  sleep 0.1
done
expect "bytes were flowing before the interrupt" test "$moved" = yes
kill -INT "$pid"
wait "$pid"
echo $? > "$d/exit-code.txt"
stats_idle
cp "$RUN/stats" "$d/server-stats.txt"

expect "exit code is 130" test "$(cat "$d/exit-code.txt")" = 130
expect "last event is failed, error=interrupted, exit_code 130" \
  jq -es '.[-1] | .event == "failed" and .error == "interrupted" and .exit_code == 130' "$d/stdout.txt"
expect "no completed event" jq -es 'all(.[]; .event != "completed")' "$d/stdout.txt"
expect "the process is gone" sh -c "! kill -0 $pid"
expect "the server was asked for fewer than all $segments segments" \
  sh -c "[ \"\$(sed -n 's/^bodies=//p' '$d/server-stats.txt')\" -lt $segments ]"
expect "the partial file is kept in the work directory, as the journal's partner" \
  sh -c "[ -f '$RUN'/work/*/partial/file-0 ] && [ -s '$RUN'/work/*/journal ]"
expect "nothing was moved into the output directory" test ! -e "$RUN/out/post"
"$here/capture.sh" interrupt-rerun -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" > /dev/null
expect "the rerun resumes: it reports resumed with segments already written" \
  jq -es 'any(.[]; .event == "resumed" and .segments > 0)' "$RUN/evidence/interrupt-rerun/stdout.txt"
expect "the rerun completes with exit 0" test "$(cat "$RUN/evidence/interrupt-rerun/exit-code.txt")" = 0
expect "the interrupt's message says running it again resumes it" \
  jq -es '.[-1].message | test("running it again resumes it")' "$d/stdout.txt"
"$here/reset.sh" "$RUN"
finish
