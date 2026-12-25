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
if [ "${BACKUP_PORT:-0}" != 0 ]; then
  backup_pid=$(cat "$RUN/backup.pid" 2> /dev/null || echo 0)
  check "backup process $backup_pid is alive and is our serve binary" sh -c \
    "kill -0 $backup_pid && ps -p $backup_pid -o command= | grep -q '$SERVE'"
  check "backup pid $backup_pid owns port $BACKUP_PORT" sh -c "lsof -nP -a -p $backup_pid -iTCP:$BACKUP_PORT -sTCP:LISTEN"
  check "greeting on the backup 127.0.0.1:$BACKUP_PORT starts with 200" bash -c \
    "exec 3<>/dev/tcp/127.0.0.1/$BACKUP_PORT && read -t 3 line <&3 && case \"\$line\" in 200*) true ;; *) false ;; esac"
fi
if [ "${WEB_PORT:-0}" != 0 ]; then
  web_pid=$(cat "$RUN/web.pid" 2> /dev/null || echo 0)
  check "fusenet serve process $web_pid is alive and is our binary" sh -c \
    "kill -0 $web_pid && ps -p $web_pid -o command= | grep -q '$FUSENET serve'"
  check "fusenet serve pid $web_pid owns port $WEB_PORT" sh -c "lsof -nP -a -p $web_pid -iTCP:$WEB_PORT -sTCP:LISTEN"
  check "fusenet serve answers /ping" sh -c "curl -fs $WEB_URL/ping | grep -q '\"status\":\"OK\"'"
fi
if [ "${INDEXER_PORT:-0}" != 0 ]; then
  indexer_pid=$(cat "$RUN/indexer.pid" 2> /dev/null || echo 0)
  check "the fake indexer process $indexer_pid is alive and is serve-indexer" sh -c \
    "kill -0 $indexer_pid && ps -p $indexer_pid -o command= | grep -q '$INDEXER'"
  check "the fake indexer pid $indexer_pid owns port $INDEXER_PORT" sh -c "lsof -nP -a -p $indexer_pid -iTCP:$INDEXER_PORT -sTCP:LISTEN"
  check "the fake indexer answers t=caps" sh -c "curl -fs '$INDEXER_URL/api?t=caps' | grep -q '<caps>'"
fi
if [ "${TVMAZE_PORT:-0}" != 0 ]; then
  tvmaze_pid=$(cat "$RUN/tvmaze.pid" 2> /dev/null || echo 0)
  check "the fake TVmaze process $tvmaze_pid is alive and is serve-tvmaze" sh -c \
    "kill -0 $tvmaze_pid && ps -p $tvmaze_pid -o command= | grep -q '$TVMAZE'"
  check "the fake TVmaze pid $tvmaze_pid owns port $TVMAZE_PORT" sh -c "lsof -nP -a -p $tvmaze_pid -iTCP:$TVMAZE_PORT -sTCP:LISTEN"
  check "the fake TVmaze finds the show" sh -c "curl -fs '$TVMAZE_URL/search/shows?q=show' | jq -e 'length == 1'"
fi
if [ "${TMDB_PORT:-0}" != 0 ]; then
  tmdb_pid=$(cat "$RUN/tmdb.pid" 2> /dev/null || echo 0)
  check "the fake TMDB pid $tmdb_pid owns port $TMDB_PORT" sh -c "lsof -nP -a -p $tmdb_pid -iTCP:$TMDB_PORT -sTCP:LISTEN"
  check "the fake TMDB finds the movie" sh -c "curl -fs '$TMDB_URL/3/movie/603?api_key=$TMDB_KEY' | jq -e '.title == \"Film\"'"
fi
if [ "${PUSHOVER_PORT:-0}" != 0 ]; then
  pushover_pid=$(cat "$RUN/pushover.pid" 2> /dev/null || echo 0)
  check "the fake Pushover pid $pushover_pid owns port $PUSHOVER_PORT" sh -c "lsof -nP -a -p $pushover_pid -iTCP:$PUSHOVER_PORT -sTCP:LISTEN"
fi
check "fusenet binary exists" test -x "$FUSENET"
# Cargo lists the inputs of each binary, including embedded templates and assets.
# A change to an unrelated unit test should not make a fresh build fail the check.
current_build() {
  python3 -I - "$1" <<'PYBUILD'
from pathlib import Path
import shlex, sys
binary = Path(sys.argv[1])
built = binary.stat().st_mtime_ns
rule = binary.with_suffix(".d").read_text().splitlines()[0]
target, _, sources = rule.partition(": ")
inputs = shlex.split(sources)
if not inputs or Path(shlex.split(target)[0]).resolve() != binary.resolve():
    sys.exit(1)
sys.exit(any(Path(source).stat().st_mtime_ns > built for source in inputs))
PYBUILD
}
check "fusenet is newer than the sources it is built from" current_build "$FUSENET"
check "serve is newer than the sources it is built from" current_build "$SERVE"
check "the NZB parses" "$FUSENET" inspect "$NZB"
check "config is not readable by others" sh -c "[ \$(stat -c %a '$CONFIG' 2>/dev/null || stat -f %Lp '$CONFIG') = 600 ]"
if [ "$TLS" = 1 ]; then
  check "TLS handshake with fixtures/nntp/tls/ca.pem, then a 200 greeting" sh -c \
    "printf 'QUIT\r\n' | openssl s_client -connect 127.0.0.1:$PORT -CAfile '$CA' -quiet 2> /dev/null | head -1 | grep -q '^200'"
else
  check "greeting on 127.0.0.1:$PORT starts with 200" bash -c \
    "exec 3<>/dev/tcp/127.0.0.1/$PORT && read -t 3 line <&3 && case \"\$line\" in 200*) true ;; *) false ;; esac"
fi
exit $bad
