# Sourced by the other scripts. Defines paths and picks the run directory.
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(git -C "$here" rev-parse --show-toplevel)
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
EVIDENCE=$TARGET/verify-evidence
FUSENET=$TARGET/debug/fusenet
SERVE=$TARGET/debug/examples/serve
INDEXER=$TARGET/debug/examples/serve-indexer
TVMAZE=$TARGET/debug/examples/serve-tvmaze
TMDB=$TARGET/debug/examples/serve-tmdb
PUSHOVER=$TARGET/debug/examples/serve-pushover
CA=$ROOT/fixtures/nntp/tls/ca.pem
USER_NAME=verify
USER_PASSWORD=verify-pw

# A TCP port on 127.0.0.1 that nothing listens on now.
free_port() {
  local port
  for port in $(seq 20000 20400 | awk 'BEGIN { srand() } { print rand() " " $0 }' | sort | cut -d' ' -f2); do
    (exec 3<> "/dev/tcp/127.0.0.1/$port") 2> /dev/null || { echo "$port"; return 0; }
  done
  return 1
}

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

# The server numbers the payload files by their position in the byte-order sort of the payload
# directory, parts from 1, and calls an article <file index>.<part>@fusenet.test.
# ids_of NAME prints the message-ids of NAME's articles, one per line.
ids_of() {
  local name=$1 index=0 file size part parts
  while IFS= read -r file; do
    if [ "$file" = "$name" ]; then
      size=$(wc -c < "$RUN/payload/$file" | tr -d ' ')
      parts=$(( (size + PART_SIZE - 1) / PART_SIZE ))
      for part in $(seq "$parts"); do echo "$index.$part@fusenet.test"; done
      return 0
    fi
    index=$((index + 1))
  done < <(ls "$RUN/payload" | LC_ALL=C sort)
  echo "no payload file named $name" >&2
  return 1
}

# How many BODY requests the server counted for each article of NAME, summed. The stats file
# is $RUN/stats unless a second argument names another one.
fetched_of() {
  local stats=${2:-$RUN/stats} id n total=0
  for id in $(ids_of "$1"); do
    n=$(grep -F "body $id=" "$stats" | cut -d= -f2)
    total=$((total + ${n:-0}))
  done
  echo "$total"
}

# The number of distinct articles of NAME that the server was asked for at all.
asked_of() {
  local stats=${2:-$RUN/stats} id n=0
  for id in $(ids_of "$1"); do
    if grep -qF "body $id=" "$stats"; then n=$((n + 1)); fi
  done
  echo "$n"
}

articles_of() { ids_of "$1" | wc -l | tr -d ' '; }

# The server's own counter, from the stats file, which refreshes every 100 ms.
counter() { sed -n "s/^$1=//p" "${2:-$RUN/stats}"; }

# fail MESSAGE: records a failed assertion, as `expect` does for a command that fails.
fail() {
  echo "FAIL  $1" | tee -a "$RESULT"
  FAILED=1
}

# stats_fresh [FILE...]: waits until each stats file (default $RUN/stats) has been rewritten twice since
# the call. The server rewrites it every 100 ms, so what it says afterwards is the server's state now and
# not a snapshot from before the call. Records a failure and returns 1 after 10 s.
stats_fresh() {
  local file last now seen end=$((SECONDS + 10))
  for file in "${@:-$RUN/stats}"; do
    last=$(stat -c %y "$file") seen=0
    while [ "$seen" -lt 2 ]; do
      if [ "$SECONDS" -ge "$end" ]; then
        fail "the server did not rewrite its stats file $file twice in 10 s"
        return 1
      fi
      sleep 0.02
      now=$(stat -c %y "$file") || continue
      if [ "$now" != "$last" ]; then last=$now seen=$((seen + 1)); fi
    done
  done
}

# stats_idle [FILE...]: stats_fresh, and then until each file says the server has no session open. A
# client that has ended has then been counted in full: its logins, its goodbye, its BODY requests. Use it
# after a client that ends, before a baseline is read and before the counters are. Records a failure
# naming the open sessions and returns 1 after 10 s.
stats_idle() {
  local file end=$((SECONDS + 10))
  for file in "${@:-$RUN/stats}"; do
    stats_fresh "$file" || return 1
    until [ "$(counter open_connections "$file")" = 0 ]; do
      if [ "$SECONDS" -ge "$end" ]; then
        fail "$(counter open_connections "$file") sessions were still open on the server of $file 10 s after the client ended"
        return 1
      fi
      sleep 0.05
    done
  done
}

# stats_quiet SECONDS [FILE] [COUNTER]: waits until the server's BODY counter (or COUNTER, such as
# connections_opened) has held one value for SECONDS, which is how a paused or held queue shows that it
# asks for nothing: what was in flight lands first and starts the count again. Fails, as a command, when
# no stretch that long comes in SECONDS + 30.
stats_quiet() {
  local file=${2:-$RUN/stats} name=${3:-bodies} last="" now still=0 polls=$(( $1 * 10 )) end=$((SECONDS + $1 + 30))
  while [ "$SECONDS" -lt "$end" ]; do
    now=$(counter "$name" "$file")
    if [ "$now" = "$last" ]; then still=$((still + 1)); else last=$now still=0; fi
    [ "$still" -ge "$polls" ] && return 0
    sleep 0.1
  done
  return 1
}

# indexer_synced: waits until the fake indexer's request file ($INDEXER_REQUESTS) holds every request made
# so far and the faults file ($INDEXER_FAULTS) has been applied. The indexer applies its faults before it
# writes the requests of a tick, so a request of ours that shows in the file is behind both. Records a
# failure and returns 1 after 10 s.
indexer_synced() {
  local url=${1:-$INDEXER_URL} requests=${2:-$INDEXER_REQUESTS}
  local marker=/fence-$RANDOM$RANDOM
  curl -s -m 10 -o /dev/null "$url$marker"
  if ! wait_until 10 grep -qF "$marker" "$requests"; then
    fail "the indexer's request file $requests did not show $marker in 10 s"
    return 1
  fi
}

# expect_path EVENTS-FILE "queued>downloading>completed" [LABEL]: the job's state events chain exactly so.
expect_path() {
  expect "${3:+$3: }the job's state path is $2" jq -es --arg path "$2" '
    ($path | split(">")) as $s
    | [.[] | select(.event == "state") | {from, to}]
      == [range(0; $s | length - 1) | {from: $s[.], to: $s[. + 1]}]' "$1"
}

# The files under DIR, as paths relative to DIR with /, in byte order.
listing() { (cd "$1" && find . -type f | sed 's|^\./||' | LC_ALL=C sort); }

# Is DIR exactly the files $RUN/expected.sha256 lists, byte for byte?
tree_equals_expected() {
  [ "$(listing "$1")" = "$(awk '{print $2}' "$RUN/expected.sha256" | LC_ALL=C sort)" ] \
    && (cd "$1" && shasum -a 256 -c "$RUN/expected.sha256")
}

# Is DIR exactly the files $RUN/expected.sha256 lists, byte for byte, once each name that starts
# with the stem OLD and a dot has OLD replaced by NEW? That is what a deobfuscated post holds.
tree_equals_expected_renamed() { # DIR OLD NEW
  local sums status
  sums=$(mktemp)
  sed "s/^\([0-9a-f]*  \)$2\./\1$3./" "$RUN/expected.sha256" > "$sums"
  [ "$(listing "$1")" = "$(awk '{print $2}' "$sums" | LC_ALL=C sort)" ] && (cd "$1" && shasum -a 256 -c "$sums")
  status=$?
  rm -f "$sums"
  return "$status"
}

# Are the files NAME... in DIR byte-identical to the payload files the server was given?
same_as_served() {
  local dir=$1 name
  shift
  for name in "$@"; do cmp -s "$dir/$name" "$RUN/payload/$name" || return 1; done
}

# A directory with nothing in it. As a process's PATH it hides every external tool.
empty_path() {
  mkdir -p "$RUN/empty-path"
  echo "$RUN/empty-path"
}

# exit_is DIR CODE: the command captured in evidence DIR exited with CODE.
exit_is() { [ "$(cat "$1/exit-code.txt")" = "$2" ]; }

# lines_of FILE: how many lines FILE has.
lines_of() { wc -l < "$1" | tr -d ' '; }

# wait_for_early PID DIR SET...: waits until the early unpacker of each SET (0, 1, ...) has a file
# in its directory of the job (work/<id>/early-<set>/.partial/), and takes the server's counters
# a moment after each. Writes DIR/early-<set>.seen, holding yes if PID was still running then, and
# DIR/server-stats-early-<set>.txt. Returns when all are seen or PID has ended. The counters refresh
# every 100 ms, so waiting makes them larger, never smaller.
wait_for_early() {
  local pid=$1 dir=$2 set pending
  shift 2
  for _ in $(seq 6000); do
    pending=0
    for set in "$@"; do
      [ -f "$dir/early-$set.seen" ] && continue
      if compgen -G "$RUN/work/*/early-$set/.partial/*" > /dev/null; then
        sleep 0.2
        cp "$RUN/stats" "$dir/server-stats-early-$set.txt"
        if kill -0 "$pid" 2> /dev/null; then echo yes; else echo no; fi > "$dir/early-$set.seen"
      else
        pending=1
      fi
    done
    [ "$pending" = 0 ] && return 0
    kill -0 "$pid" 2> /dev/null || return 0
    sleep 0.01
  done
}

# --- fusenet serve, driven as an app drives it: the SABnzbd API with the full key ------------------

# A string value of the server's config file. `fusenet serve` writes the keys to [web], and an
# [[indexer]] table has an api_key of its own, so the table is part of the question.
table_value() { # TABLE KEY
  awk -v table="[$1]" -v name="$2" '/^\[/ { in_table = ($0 == table) }
    in_table && index($0, name " = \"") == 1 { value = $0; sub(/^[^"]*"/, "", value); sub(/"$/, "", value); print value; exit }' \
    "$WEB_DIR/config.toml"
}
web_value() { table_value web "$1"; }

# The full key (api_key), read from the server's config file.
web_key() { web_value api_key; }

# The feed key, which the links of a Newznab feed carry.
feed_key() { web_value feed_key; }

# feed_links FILE: the <link> of each <item> of an RSS file, one per line.
feed_links() {
  python3 -I -c 'import sys, xml.etree.ElementTree as E
for item in E.parse(sys.argv[1]).getroot().iter("item"): print(item.findtext("link"))' "$1"
}

# db_at FILE SQL: the rows SQL selects from the SQLite database FILE, read-only, one line each with the
# columns joined by "|".
db_at() {
  python3 -I -c 'import sqlite3, sys
connection = sqlite3.connect("file:" + sys.argv[1] + "?mode=ro", uri=True)
for row in connection.execute(sys.argv[2]): print("|".join(str(value) for value in row))' "$1" "$2"
}

# db SQL: the same for the server's own database.
db() { db_at "$WEB_DIR/fusenet.db" "$1"; }

# sab QUERY [curl args...]: the JSON answer to /api?QUERY, with the full key in X-Api-Key.
sab() {
  local query=$1
  shift
  curl -s -m 20 -H "X-Api-Key: $(web_key)" "$@" "$WEB_URL/api?$query&output=json"
}

# wait_until SECONDS command...: runs the command every 0.2 s until it succeeds; fails when the time is up.
wait_until() {
  local end=$((SECONDS + $1))
  shift
  while :; do
    "$@" && return 0
    [ "$SECONDS" -ge "$end" ] && return 1
    sleep 0.2
  done
}

# job_state ID [QUERY]: where the job is and what its slot says: queue:Downloading, history:Completed,
# or none. QUERY is added to both lists (category=tv, say). The queue is read first, as Sonarr does,
# so a job on its way to history is never in neither.
job_state() {
  local slot
  slot=$(sab "mode=queue${2:+&$2}" | jq -c --arg id "$1" '.queue.slots[]? | select(.nzo_id == $id)')
  if [ -n "$slot" ]; then echo "queue:$(jq -r .status <<< "$slot")"; return 0; fi
  slot=$(sab "mode=history&limit=0${2:+&$2}" | jq -c --arg id "$1" '.history.slots[]? | select(.nzo_id == $id)')
  if [ -n "$slot" ]; then echo "history:$(jq -r .status <<< "$slot")"; return 0; fi
  echo none
}
state_is() { [ "$(job_state "$1")" = "$2" ]; }

# slot_of ID: the job's slot, from the queue or from history (archive=0), as one line of JSON.
slot_of() {
  { sab "mode=queue" | jq -c --arg id "$1" '.queue.slots[]? | select(.nzo_id == $id)'
    sab "mode=history&limit=0" | jq -c --arg id "$1" '.history.slots[]? | select(.nzo_id == $id)'
  } | head -1
}

# history_rows ID: how many history rows (archived ones included) carry the id.
history_rows() {
  { sab "mode=history&limit=0"; sab "mode=history&limit=0&archive=1"; } \
    | jq -s --arg id "$1" '[.[].history.slots[]? | select(.nzo_id == $id)] | length'
}

# Is DIR exactly the one payload file NAME, byte for byte as in expected.sha256?
folder_is_file() {
  [ "$(listing "$1")" = "$2" ] && (cd "$1" && grep "  $2\$" "$RUN/expected.sha256" | shasum -a 256 -c)
}

# downloads_set KEY VALUE: puts `KEY = VALUE` (VALUE as TOML writes it, so a string has its quotes) into the
# [downloads] table of the server's config file, replacing the KEY the table has. The server reads it
# again at reload_web.
downloads_set() {
  local edit=$WEB_DIR/config.toml.edit
  awk -v key="$1" -v line="$1 = $2" '
    /^\[/ { in_downloads = ($0 == "[downloads]") }
    in_downloads && index($0, key " = ") == 1 { next }
    { print }
    $0 == "[downloads]" { print line }' "$WEB_DIR/config.toml" > "$edit" \
    && cat "$edit" > "$WEB_DIR/config.toml"
  rm -f "$edit"
}

# reload_web: asks the running server to read its config file again, with the full key; the answer is
# the HTTP status, 200 when it was done.
reload_web() {
  curl -s -m 20 -X POST -H "X-Api-Key: $(web_key)" -o /dev/null -w '%{http_code}' "$WEB_URL/native/v1/reload"
}

# wait_web_ready: the server answers /ping, or has already ended.
wait_web_ready() {
  for _ in $(seq 200); do
    curl -fs -m 2 "$WEB_URL/ping" > /dev/null 2>&1 && return 0
    [ -f "$RUN/web.exit.$(cat "$RUN/web.pid")" ] && return 1
    sleep 0.1
  done
  return 1
}

# start_web [VAR=value ...]: starts fusenet serve on this run's data directory and port, as launch.sh
# does, with VAR=value added to its environment. Its output is appended to web.out and web.err. web.pid
# is the server's pid, and web.exit.<pid> holds its exit status once it ends (134 is SIGABRT), written
# by a subshell that waits for it, so the journey's own output stays free of the shell's job reports.
start_web() {
  (
    env "$@" "$FUSENET" serve --config "$WEB_DIR/config.toml" --listen "127.0.0.1:$WEB_PORT" \
      >> "$RUN/web.out" 2>> "$RUN/web.err" &
    pid=$!
    echo "$pid" > "$RUN/web.pid"
    exec 2> /dev/null
    wait "$pid"
    echo $? > "$RUN/web.exit.$pid"
  ) > /dev/null 2>&1 < /dev/null &
  disown
  for _ in $(seq 50); do [ -s "$RUN/web.pid" ] && break; sleep 0.1; done
}

# wait_web_exit PID SECONDS: waits for the server PID, started by start_web, to end and prints its exit status.
wait_web_exit() {
  wait_until "$2" test -f "$RUN/web.exit.$1" && cat "$RUN/web.exit.$1"
}

# stop_web: SIGTERM, as a service manager does, and wait for the server to end.
stop_web() {
  local pid
  pid=$(cat "$RUN/web.pid")
  kill -TERM "$pid" 2> /dev/null
  wait_until 20 sh -c "! kill -0 $pid 2> /dev/null"
}
