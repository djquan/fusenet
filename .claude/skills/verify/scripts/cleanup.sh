#!/usr/bin/env bash
# Stops the server this run started and deletes the scratch state (payload, work, out).
# The evidence stays: expected hashes, NZB, config, server logs, stats and evidence/.
# Safe to run twice. Never kills anything it did not start.
#
# usage: scripts/cleanup.sh [run-dir]
set -uo pipefail
. "$(dirname "$0")/common.sh"
use_run "${1:-}"
pid=$(cat "$RUN/server.pid" 2> /dev/null || echo 0)
if [ "$pid" -gt 0 ] && ps -p "$pid" -o command= 2> /dev/null | grep -q "$SERVE"; then
  kill "$pid"
  for _ in $(seq 50); do kill -0 "$pid" 2> /dev/null || break; sleep 0.1; done
fi
if kill -0 "$pid" 2> /dev/null; then echo "server $pid did not stop" >&2; exit 1; fi
rm -rf "$RUN/payload" "$RUN/work" "$RUN/out"
echo "cleaned $RUN; kept: $(ls "$RUN" | tr '\n' ' ')"
