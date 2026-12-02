# Sourced by the other scripts. Defines paths and picks the run directory.
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(git -C "$here" rev-parse --show-toplevel)
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
EVIDENCE=$TARGET/verify-evidence
FUSENET=$TARGET/debug/fusenet
SERVE=$TARGET/debug/examples/serve
CA=$ROOT/fixtures/nntp/tls/ca.pem
USER_NAME=verify
USER_PASSWORD=verify-pw

# Sets RUN from $1, then $RUN, then the newest launch, and loads that run's env.sh.
use_run() {
  RUN=${1:-${RUN:-}}
  if [ -z "$RUN" ] && [ -L "$EVIDENCE/latest" ]; then
    RUN=$(readlink "$EVIDENCE/latest")
  fi
  if [ -z "$RUN" ] || [ ! -f "$RUN/env.sh" ]; then
    echo "no run directory: run scripts/launch.sh first, or pass one" >&2
    exit 2
  fi
  . "$RUN/env.sh"
}

# Journey scripts record one line per assertion in $RUN/evidence/<feature>/result.txt.
begin() {
  RESULT=$RUN/evidence/$1/result.txt
  mkdir -p "$(dirname "$RESULT")"
  : > "$RESULT"
  FAILED=0
}
expect() { # description, command...
  local what=$1
  shift
  if "$@" > /dev/null 2>&1; then
    echo "PASS  $what" | tee -a "$RESULT"
  else
    echo "FAIL  $what" | tee -a "$RESULT"
    FAILED=1
  fi
}
finish() {
  if [ "$FAILED" = 0 ]; then echo "RESULT: pass" | tee -a "$RESULT"; else echo "RESULT: FAIL" | tee -a "$RESULT"; fi
  exit "$FAILED"
}
