#!/usr/bin/env bash
# Runs a command and records it as evidence: command, stdout, stderr and exit code go to
# $RUN/evidence/<label>/. Always exits 0 so a failing command can be asserted on.
#
# usage: scripts/capture.sh <label> -- <command> [args...]
set -euo pipefail
. "$(dirname "$0")/common.sh"
use_run
label=$1
shift
[ "${1:-}" = -- ] && shift
dir=$RUN/evidence/$label
mkdir -p "$dir"
printf '%q ' "$@" > "$dir/command.txt"
echo >> "$dir/command.txt"
set +e
"$@" > "$dir/stdout.txt" 2> "$dir/stderr.txt"
code=$?
set -e
echo "$code" > "$dir/exit-code.txt"
echo "$label: exit $code (evidence in $dir)"
