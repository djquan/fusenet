#!/usr/bin/env bash
# Read-only: is this run's server worth driving? Exits 1 and says why when it is not.
#
# usage: scripts/doctor.sh [run-dir]
set -uo pipefail
. "$(dirname "$0")/common.sh"
use_run "${1:-}"
bad=0
check() { # description, command...
  local what=$1
  shift
  if "$@" > /dev/null 2>&1; then echo "ok    $what"; else echo "FAIL  $what"; bad=1; fi
}

pid=$(cat "$RUN/server.pid" 2> /dev/null || echo 0)
check "server process $pid is alive" kill -0 "$pid"
check "pid $pid is our serve binary" sh -c "ps -p $pid -o command= | grep -q '$SERVE'"
check "pid $pid owns port $PORT" sh -c "lsof -nP -a -p $pid -iTCP:$PORT -sTCP:LISTEN"
check "fusenet binary exists" test -x "$FUSENET"
check "fusenet is newer than the sources it is built from" sh -c \
  "! find '$ROOT/crates' -name '*.rs' -not -path '*/fusenet-testserver/*' -not -path '*/tests/*' -not -path '*/benches/*' -newer '$FUSENET' | grep -q ."
check "serve is newer than the test server and yEnc sources" sh -c \
  "! find '$ROOT/crates/fusenet-testserver' '$ROOT/crates/fusenet-yenc' -name '*.rs' -not -path '*/tests/*' -not -path '*/benches/*' -newer '$SERVE' | grep -q ."
check "the NZB parses" "$FUSENET" inspect "$NZB"
check "config is not readable by others" sh -c "[ \$(stat -f %Lp '$CONFIG' 2>/dev/null || stat -c %a '$CONFIG') = 600 ]"
if [ "$TLS" = 1 ]; then
  check "TLS handshake with fixtures/nntp/tls/ca.pem, then a 200 greeting" sh -c \
    "printf 'QUIT\r\n' | openssl s_client -connect 127.0.0.1:$PORT -CAfile '$CA' -quiet 2> /dev/null | head -1 | grep -q '^200'"
else
  check "greeting on 127.0.0.1:$PORT starts with 200" sh -c \
    "exec 3<>/dev/tcp/127.0.0.1/$PORT && read -t 3 line <&3 && case \"\$line\" in 200*) true ;; *) false ;; esac"
fi
exit $bad
