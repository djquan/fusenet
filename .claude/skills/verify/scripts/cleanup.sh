#!/usr/bin/env bash
# Stops the server (and the backup, the fake indexer, the fake TVmaze and fusenet serve) this run started and deletes the scratch state (payload, work, out,
# and the work, complete, watched and library folders of fusenet serve).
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
tvmaze_pid=$(cat "$RUN/tvmaze.pid" 2> /dev/null || echo 0)
if [ "$tvmaze_pid" -gt 0 ] && ps -p "$tvmaze_pid" -o command= 2> /dev/null | grep -q "$TVMAZE"; then
  kill "$tvmaze_pid"
  for _ in $(seq 50); do kill -0 "$tvmaze_pid" 2> /dev/null || break; sleep 0.1; done
  if kill -0 "$tvmaze_pid" 2> /dev/null; then echo "the TVmaze $tvmaze_pid did not stop" >&2; exit 1; fi
fi
web_pid=$(cat "$RUN/web.pid" 2> /dev/null || echo 0)
if [ "$web_pid" -gt 0 ] && ps -p "$web_pid" -o command= 2> /dev/null | grep -q "$FUSENET serve"; then
  kill -TERM "$web_pid"
  for _ in $(seq 100); do kill -0 "$web_pid" 2> /dev/null || break; sleep 0.1; done
  if kill -0 "$web_pid" 2> /dev/null; then echo "fusenet serve $web_pid did not stop" >&2; exit 1; fi
fi
rm -rf "$RUN/payload" "$RUN/work" "$RUN/out" "$RUN/web-work" "$RUN/web-complete" "$RUN/web-watch" "$RUN/library"
echo "cleaned $RUN; kept: $(ls "$RUN" | tr '\n' ' ')"
