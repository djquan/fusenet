#!/usr/bin/env bash
# Empties the run's work and output directories so the next download starts from nothing.
# A failed or interrupted job leaves its work directory behind, and the next run refuses it.
#
# usage: scripts/reset.sh [run-dir]
set -euo pipefail
. "$(dirname "$0")/common.sh"
use_run "${1:-}"
rm -rf "$RUN/work" "$RUN/out"
mkdir "$RUN/work" "$RUN/out"
