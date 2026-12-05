#!/usr/bin/env bash
# Journey: the modes of the SABnzbd API that stop the process, through the real binary (feature:
# serve-tier3, plan M11). For each of shutdown, restart and restart_repair the journey starts the server,
# adds a job and waits until the job is downloading, and then:
#   - the first time, asks for the stop with no key, a wrong key, the NZB key and the feed key, which are
#     each refused with a 403 while the server and the job go on;
#   - asks with the full key: the answer {"status":true} is whole (the length it promised, curl's own
#     status 0), the process ends with exit status 0 for shutdown and 75 for the other two, the port is
#     closed, the database says the exit was clean and the job is still unfinished;
#   - starts the server again, as a supervisor would, and the same id ends Completed, byte for byte.
# Needs a job that is still downloading when the stop comes:
#   PAYLOAD="big.bin:3000000" scripts/launch.sh --serve --serve-news --slow 150000
# The journey stops the server the launch started (SIGTERM) and runs its own, one for each start; the last
# one is left running, and web.pid is its pid, so cleanup stops it. Writes evidence/serve-tier3-process/
# in the run directory.
#
# usage: scripts/serve-tier3-process.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-tier3-process

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-tier3-process.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }
expect "this run serves one file of 3 MB (big.bin) in articles of 100000 bytes, so a job takes seconds" \
  test "$(ls "$RUN/payload")" = big.bin -a "$(wc -c < "$RUN/payload/big.bin")" = 3000000 -a "$PART_SIZE" = 100000

d=$RUN/evidence/serve-tier3-process
mkdir -p "$d"
add() { # NAME: adds the post as NAME under tv and prints the id
  curl -s -m 20 -H "X-Api-Key: $(web_key)" -F "name=@$RUN/post.nzb;filename=$1.nzb;type=application/x-nzb" \
    "$WEB_URL/api?mode=addfile&cat=tv&output=json" | jq -r '.nzo_ids[0] // empty'
}
meta() { db "SELECT CAST(value AS TEXT) FROM meta WHERE key = '$1'"; }
phase() { db "SELECT phase FROM job WHERE nzo_id = '$1'"; }
underway() { [ "$(job_state "$1")" = queue:Downloading ] && [ "$(counter bodies)" -ge "$2" ]; }
port_closed() { ! curl -s -m 2 -o /dev/null "$WEB_URL/ping"; }
back() { [ "$(job_state "$1")" != none ]; }
stops() { grep -c ' stopped$' "$WEB_DIR/logs/fusenet.log"; }

expect "the server the launch started stops on SIGTERM" stop_web
start_web
expect "a server of the journey's own starts, so that its exit status can be read" wait_web_ready
first=1
for mode in shutdown restart restart_repair; do
  case $mode in
    shutdown) want=0 said='a shutdown$' ;;
    restart) want=75 said='a restart$' ;;
    restart_repair) want=75 said='a restart with a repair of the queue' ;;
  esac
  pid=$(cat "$RUN/web.pid")
  stats_fresh
  base=$(counter bodies)
  id=$(add "Process.$mode")
  expect "t3-stop: $mode: addfile answers one id" test -n "$id"
  expect "t3-stop: $mode: the job is downloading and the news server has been asked for 3 articles of it" wait_until 30 underway "$id" $((base + 3))
  expect "t3-stop: $mode: the database says this run has not ended: clean_exit is 0" test "$(meta clean_exit)" = 0

  if [ "$first" = 1 ]; then
    first=0
    key_of() { case $1 in none) echo "" ;; wrong) echo not-the-key ;; nzb) web_value nzb_key ;; feed) feed_key ;; esac; }
    for who in none wrong nzb feed; do
      key=
      [ "$who" = none ] || key="&apikey=$(key_of "$who")"
      code=$(curl -s -m 20 -o "$d/$mode-$who.body" -w '%{http_code}' "$WEB_URL/api?mode=$mode&output=json$key")
      want_body='API Key Incorrect'
      [ "$who" = none ] && want_body='API Key Required'
      expect "t3-stop: $mode with $who key is a 403, $want_body" test "$code" = 403 -a "$(cat "$d/$mode-$who.body")" = "$want_body"
    done
    expect "t3-stop: the four refusals stopped nothing: the process is alive, answers /ping, and the job is still downloading" \
      sh -c "kill -0 $pid && curl -fs -m 5 '$WEB_URL/ping' > /dev/null"
    expect "t3-stop: and the job is still downloading, with the news server being asked for more" \
      wait_until 30 underway "$id" $(( $(counter bodies) + 1 ))
  fi

  stopped_before=$(stops)
  curl -s -m 20 -D "$d/$mode.headers" -o "$d/$mode.body" -w '%{http_code}' -H "X-Api-Key: $(web_key)" "$WEB_URL/api?mode=$mode&output=json" > "$d/$mode.status"
  echo $? > "$d/$mode.curl-exit"
  promised=$(sed -n 's/^content-length: *\([0-9]*\).*/\1/Ip' "$d/$mode.headers" | tr -d '\r')
  expect "t3-stop: $mode: the full key gets 200 and {\"status\":true} whole: curl read the $promised bytes it was promised and exited 0" \
    test "$(cat "$d/$mode.status")" = 200 -a "$(cat "$d/$mode.curl-exit")" = 0 -a "$(cat "$d/$mode.body")" = '{"status":true}' \
      -a "$promised" = "$(wc -c < "$d/$mode.body" | tr -d ' ')"
  code=$(wait_web_exit "$pid" 40)
  echo "$code" > "$d/$mode.exit-code"
  expect "t3-stop: $mode: the process ends with exit status $want" test "$code" = "$want"
  expect "t3-stop: $mode: the port is closed" wait_until 10 port_closed
  expect "t3-stop: $mode: the database says the exit was clean: clean_exit is 1" test "$(meta clean_exit)" = 1
  expect "t3-stop: $mode: the job is unfinished in the database, in phase active, and no work was lost" \
    test "$(phase "$id")" = active -a -n "$(ls -A "$WEB_WORK")" -a ! -e "$WEB_COMPLETE/tv/Process.$mode"
  expect "t3-stop: $mode: the log says that the server stopped, once more" test "$(stops)" = $((stopped_before + 1))
  expect "t3-stop: $mode: and says that the SABnzbd API asked for it, once" \
    test "$(grep -c "the SABnzbd API asked for $said" "$WEB_DIR/logs/fusenet.log")" = 1

  start_web
  expect "t3-stop: $mode: started again, as a supervisor would" wait_web_ready
  expect "t3-stop: $mode: the job is back: the same id is in the queue or already in history" wait_until 30 back "$id"
  expect "t3-stop: $mode: the same id ends Completed" wait_until 120 state_is "$id" history:Completed
  expect "t3-stop: $mode: its folder is the post, byte for byte" tree_equals_expected "$WEB_COMPLETE/tv/Process.$mode"
  expect "t3-stop: $mode: one history row, and no work directory left" test "$(history_rows "$id")" = 1 -a -z "$(ls -A "$WEB_WORK")"
done

expect "t3-stop: the history holds the three jobs, all Completed" \
  test "$(sab 'mode=history&limit=0' | jq -r '[.history.slots[].status] | join(",")')" = Completed,Completed,Completed
finish
