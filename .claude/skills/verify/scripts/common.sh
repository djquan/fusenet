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
