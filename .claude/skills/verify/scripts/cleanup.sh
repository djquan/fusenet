#!/usr/bin/env bash
# Stops the server (and the backup, the fake indexer, the fake TVmaze, TMDB and Pushover and fusenet serve) this run started and deletes the scratch state (payload, work, out,
# and the work, complete and watched folders of fusenet serve).
# The evidence stays: expected hashes, NZB, config, server logs, stats and evidence/.
# Safe to run twice. Never kills anything it did not start.
#
# usage: scripts/cleanup.sh [run-dir]
set -uo pipefail
. "$(dirname "$0")/common.sh"
use_run "${1:-}"
for name in server backup; do
  pid=$(cat "$RUN/$name.pid" 2> /dev/null || echo 0)
  if [ "$pid" -gt 0 ] && ps -p "$pid" -o command= 2> /dev/null | grep -q "$SERVE"; then
    kill "$pid"
    for _ in $(seq 50); do kill -0 "$pid" 2> /dev/null || break; sleep 0.1; done
  fi
  if [ "$pid" -gt 0 ] && kill -0 "$pid" 2> /dev/null; then echo "$name $pid did not stop" >&2; exit 1; fi
done
indexer_pid=$(cat "$RUN/indexer.pid" 2> /dev/null || echo 0)
if [ "$indexer_pid" -gt 0 ] && ps -p "$indexer_pid" -o command= 2> /dev/null | grep -q "$INDEXER"; then
  kill "$indexer_pid"
  for _ in $(seq 50); do kill -0 "$indexer_pid" 2> /dev/null || break; sleep 0.1; done
  if kill -0 "$indexer_pid" 2> /dev/null; then echo "the indexer $indexer_pid did not stop" >&2; exit 1; fi
fi
# stop_fake NAME PROGRAM: stops the fake NAME this run started, if it is still that program.
stop_fake() {
  local pid
  pid=$(cat "$RUN/$1.pid" 2> /dev/null || echo 0)
  if [ "$pid" -gt 0 ] && ps -p "$pid" -o command= 2> /dev/null | grep -q "$2"; then
    kill "$pid"
    for _ in $(seq 50); do kill -0 "$pid" 2> /dev/null || break; sleep 0.1; done
    if kill -0 "$pid" 2> /dev/null; then echo "the $1 $pid did not stop" >&2; exit 1; fi
  fi
}
stop_fake tvmaze "$TVMAZE"
stop_fake tmdb "$TMDB"
stop_fake pushover "$PUSHOVER"
web_pid=$(cat "$RUN/web.pid" 2> /dev/null || echo 0)
if [ "$web_pid" -gt 0 ] && ps -p "$web_pid" -o command= 2> /dev/null | grep -q "$FUSENET serve"; then
  kill -TERM "$web_pid"
  for _ in $(seq 100); do kill -0 "$web_pid" 2> /dev/null || break; sleep 0.1; done
  if kill -0 "$web_pid" 2> /dev/null; then echo "fusenet serve $web_pid did not stop" >&2; exit 1; fi
fi
rm -rf "$RUN/payload" "$RUN/work" "$RUN/out" "$RUN/web-work" "$RUN/web-complete" "$RUN/web-watch"
echo "cleaned $RUN; kept: $(ls "$RUN" | tr '\n' ' ')"
