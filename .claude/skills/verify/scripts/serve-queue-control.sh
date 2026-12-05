#!/usr/bin/env bash
# Journey: what an app does to the queue of `fusenet serve` through the SABnzbd API, with the full
# key (feature: serve-queue-control, plan HP1). Three jobs, each its own NZB cut from post.nzb by
# file: A, a big one that runs for several seconds, then B and C, which wait.
#   - queue lists A Downloading, B and C Queued;
#   - queue&name=pause&value=B makes B Paused and answers {"status":true,"nzo_ids":[B]}; resume puts it back;
#   - mode=pause stops them all, the header says paused and status Paused; mode=resume goes on;
#   - queue&name=priority&value=C&value2=1 answers {"position":N}, C is listed before B and completes
#     before B (and A, which a higher priority does not take the slot from until it has run 30 s,
#     completes first);
#   - priority of an unknown id answers {"position":-1};
# then three jobs again: queue&name=pause&value=A, A the active one, suspends it: A is Paused, B and
# C run and complete while none of A's articles is asked for, A's work directory stays, and resumed
# it completes having fetched again at most the articles in flight;
# then three jobs once more: queue&name=delete&value=B&del_files=1 answers {"status":true,"nzo_ids":[B]}
# and B is gone; deleting the active A cancels it, its work directory is gone, and C runs; and with
# the NZB key or no key, every one of these modes is a 403 that changes nothing. Needs:
#   PAYLOAD="a-big.bin:6000000 b-mid.bin:1000000 c-mid.bin:1000000" scripts/launch.sh --part-size 100000 --serve --serve-news --slow 300000
# (three files of the post, 100000-byte articles, four connections of 300 kB/s each: A is 5 s of
# downloading, B and C a second each). Writes evidence/serve-queue-control-*/ in the run directory.
#
# usage: scripts/serve-queue-control.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-queue-control

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-queue-control.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }
expect "this run serves the three files of the post (a-big.bin, b-mid.bin, c-mid.bin)" \
  test "$(ls "$RUN/payload" | tr '\n' ' ')" = 'a-big.bin b-mid.bin c-mid.bin '

key=$(web_key)
d=$RUN/evidence/serve-queue-control
mkdir -p "$d"

# --- one NZB for each file of the post
nzb_of_file() { awk -v n="$1" '/<\/nzb>/ { next } /<file / { i++ } i == 0 || i == n { print } END { print "</nzb>" }' "$RUN/post.nzb"; }
nzb_of_file 1 > "$RUN/a.nzb"
nzb_of_file 2 > "$RUN/b.nzb"
nzb_of_file 3 > "$RUN/c.nzb"
expect "the three NZBs parse ($(articles_of a-big.bin), $(articles_of b-mid.bin) and $(articles_of c-mid.bin) articles)" \
  sh -c "for f in a b c; do '$FUSENET' inspect '$RUN'/\$f.nzb || exit 1; done"

add() { # NAME FILE: adds the NZB under tv and prints the id
  curl -s -m 20 -H "X-Api-Key: $key" -F "name=@$RUN/$2.nzb;filename=$1.nzb;type=application/x-nzb" \
    "$WEB_URL/api?mode=addfile&cat=tv&output=json" | jq -r '.nzo_ids[0] // empty'
}
act() { sab "$1"; } # a queue or history action, answered in JSON
status_of() { sab mode=queue | jq -r --arg id "$1" '.queue.slots[] | select(.nzo_id == $id) | .status'; }
place_of() { sab mode=queue | jq --arg id "$1" '[.queue.slots[].nzo_id] | index($id)'; }
queue_is() { [ "$(status_of "$1")" = "$2" ]; }
answer_is() { [ "$(jq -c . <<< "$1")" = "$2" ]; }
bodies() { counter bodies; }
bodies_grow() { [ "$(bodies)" -gt "$1" ]; }
# stops SECONDS: the server's BODY counter holds one value for SECONDS, once what was in flight has landed.
stops() {
  local began=$SECONDS
  stats_quiet "$1" || { echo "bodies: still moving $((SECONDS - began)) s after the pause (wanted $1 s quiet)" >> "$d/counters.txt"; return 1; }
  echo "bodies: $(bodies), quiet for ${1} s after $((SECONDS - began - $1)) s for what was in flight to land" >> "$d/counters.txt"
}
# await_completed ID...: polls both lists until all are Completed; prints the ids in the order they were first seen so.
await_completed() {
  local end=$((SECONDS + 150)) seen="" id completed
  while [ "$SECONDS" -lt "$end" ]; do
    completed=" $(sab 'mode=history&limit=0' | jq -r '.history.slots[]? | select(.status == "Completed") | .nzo_id' | tr '\n' ' ') "
    for id in "$@"; do
      case " $seen " in *" $id "*) continue ;; esac
      case "$completed" in *" $id "*) seen="$seen $id" ;; esac
    done
    [ "$(echo $seen | wc -w | tr -d ' ')" = "$#" ] && break
    sleep 0.1
  done
  echo $seen
}

# --- round one: pause, resume, priority
a=$(add Job.A a)
b=$(add Job.B b)
c=$(add Job.C c)
expect "three adds answered three different ids" test -n "$a" -a -n "$b" -a -n "$c" -a "$a" != "$b" -a "$b" != "$c" -a "$a" != "$c"
expect "queue: A is Downloading" wait_until 30 queue_is "$a" Downloading
expect "queue: B and C are Queued" test "$(status_of "$b") $(status_of "$c")" = "Queued Queued"
sab mode=queue | jq . > "$d/queue-start.json"

answer=$(act "mode=queue&name=pause&value=$b")
echo "$answer" > "$d/pause-b.json"
expect "queue pause of B answers {\"status\":true,\"nzo_ids\":[B]}" answer_is "$answer" "{\"status\":true,\"nzo_ids\":[\"$b\"]}"
expect "B is Paused, C Queued and A still Downloading; the queue header is not paused" \
  test "$(status_of "$b") $(status_of "$c") $(status_of "$a") $(sab mode=queue | jq -r .queue.paused)" = "Paused Queued Downloading false"
answer=$(act "mode=queue&name=resume&value=$b")
expect "queue resume of B answers {\"status\":true,\"nzo_ids\":[B]}" answer_is "$answer" "{\"status\":true,\"nzo_ids\":[\"$b\"]}"
expect "B is Queued again" test "$(status_of "$b")" = Queued

answer=$(act mode=pause)
echo "$answer" > "$d/pause-all.json"
expect "mode=pause answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "the queue header says paused, status Paused" \
  test "$(sab mode=queue | jq -c '[.queue.paused, .queue.status]')" = '[true,"Paused"]'
expect "the server is asked for no article for 2 s under the queue's pause" stops 2
expect "B and C are still Queued and untouched" \
  test "$(asked_of b-mid.bin) $(asked_of c-mid.bin) $(status_of "$b") $(status_of "$c")" = "0 0 Queued Queued"
sab mode=queue | jq . > "$d/queue-all-paused.json"
paused_at=$(bodies)
answer=$(act mode=resume)
expect "mode=resume answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "the queue header is not paused" test "$(sab mode=queue | jq -r .queue.paused)" = false
expect "and the server is asked for articles again" wait_until 10 bodies_grow "$paused_at"
expect "A is Downloading" wait_until 10 queue_is "$a" Downloading

answer=$(act "mode=queue&name=priority&value=$c&value2=1")
echo "$answer" > "$d/priority-c.json"
expect "priority of C to High answers {\"position\":N} with an integer N" test "$(jq -r '.position | type' <<< "$answer")" = number
expect "N is the place C has in the queue now" test "$(jq .position <<< "$answer")" = "$(place_of "$c")"
expect "C is listed before B" test "$(place_of "$c")" -lt "$(place_of "$b")"
expect "C's priority says High" test "$(sab mode=queue | jq -r --arg id "$c" '.queue.slots[] | select(.nzo_id == $id) | .priority')" = High
expect "A, which was running, is still Downloading: it has not run the 30 s a higher priority waits for" test "$(status_of "$a")" = Downloading
expect "priority of an unknown id answers {\"position\":-1}" \
  answer_is "$(act 'mode=queue&name=priority&value=SABnzbd_nzo_nope&value2=1')" '{"position":-1}'
sab mode=queue | jq . > "$d/queue-after-priority.json"

order=$(await_completed "$a" "$b" "$c")
echo "completion order: $order" | tee "$d/order.txt"
expect "A completes first, then C, then B" test "$order" = "$a $c $b"
expect "A's folder holds a-big.bin, byte for byte" folder_is_file "$WEB_COMPLETE/tv/Job.A" a-big.bin
expect "B's folder holds b-mid.bin, byte for byte" folder_is_file "$WEB_COMPLETE/tv/Job.B" b-mid.bin
expect "C's folder holds c-mid.bin, byte for byte" folder_is_file "$WEB_COMPLETE/tv/Job.C" c-mid.bin
expect "the queue is empty and no work directory is left" test "$(sab mode=queue | jq '.queue.slots | length')" = 0 -a -z "$(ls -A "$WEB_WORK")"

# --- round two: pausing the active job suspends it, and the next job takes the slot
a_before=$(fetched_of a-big.bin)
a=$(add Sus.A a)
b=$(add Sus.B b)
c=$(add Sus.C c)
expect "three more adds answered three ids" test -n "$a" -a -n "$b" -a -n "$c"
expect "queue: A is Downloading" wait_until 30 queue_is "$a" Downloading
a_fetched() { [ "$(fetched_of a-big.bin)" -gt "$1" ]; }
expect "A has fetched some articles" wait_until 30 a_fetched $((a_before + 5))
b_before=$(fetched_of b-mid.bin)
answer=$(act "mode=queue&name=pause&value=$a")
echo "$answer" > "$d/suspend-pause-a.json"
expect "queue pause of the active A answers {\"status\":true,\"nzo_ids\":[A]}" answer_is "$answer" "{\"status\":true,\"nzo_ids\":[\"$a\"]}"
expect "A is Paused" wait_until 10 queue_is "$a" Paused
b_asked() { [ "$(fetched_of b-mid.bin)" -gt "$b_before" ]; }
expect "the slot is free: B's articles are asked for" wait_until 20 b_asked
expect "B and C complete while A is paused, in that order" test "$(await_completed "$b" "$c")" = "$b $c"
expect "B's folder holds b-mid.bin, byte for byte" folder_is_file "$WEB_COMPLETE/tv/Sus.B" b-mid.bin
expect "C's folder holds c-mid.bin, byte for byte" folder_is_file "$WEB_COMPLETE/tv/Sus.C" c-mid.bin
expect "A is still Paused, in the queue" test "$(status_of "$a")" = Paused
expect "A's work directory is kept (its own is the one left)" test "$(ls "$WEB_WORK" | wc -l | tr -d ' ')" = 1
expect "the server is asked for no article of A for 2 s" stops 2
sab mode=queue | jq . > "$d/queue-a-suspended.json"
act "mode=queue&name=resume&value=$a" > /dev/null
expect "resumed, A is Downloading again" wait_until 10 queue_is "$a" Downloading
expect "A completes" test "$(await_completed "$a")" = "$a"
expect "A's folder holds a-big.bin, byte for byte" folder_is_file "$WEB_COMPLETE/tv/Sus.A" a-big.bin
refetched=$(( $(fetched_of a-big.bin) - a_before - $(articles_of a-big.bin) ))
echo "articles of A fetched twice: $refetched (at most the four in flight)" | tee "$d/suspend-refetched.txt"
expect "A fetched again at most the four articles that were in flight" test "$refetched" -le 4
expect "the queue is empty and no work directory is left" test "$(sab mode=queue | jq '.queue.slots | length')" = 0 -a -z "$(ls -A "$WEB_WORK")"

# --- round three: delete, and the keys
a=$(add Del.A a)
b=$(add Del.B b)
c=$(add Del.C c)
expect "three more adds answered three ids" test -n "$a" -a -n "$b" -a -n "$c"
expect "queue: A is Downloading" wait_until 30 queue_is "$a" Downloading
b_fetched=$(fetched_of b-mid.bin)

nzb_key=$(sed -n 's/^nzb_key = "\(.*\)"/\1/p' "$WEB_DIR/config.toml" | head -1)
refused() { # LABEL curl-args...: the status line and the body of the answer, as "403 API Key Incorrect"
  local label=$1
  shift
  "$here/capture.sh" "serve-queue-control-$label" -- curl -si -m 20 "$@" > /dev/null
  echo "$(sed -n '1s/^HTTP\/[0-9.]* \([0-9]*\).*/\1/p' "$RUN/evidence/serve-queue-control-$label/stdout.txt") $(sed '1,/^\r\{0,1\}$/d' "$RUN/evidence/serve-queue-control-$label/stdout.txt")"
}
n=0
for mode in "mode=pause" "mode=resume" "mode=queue&name=pause&value=$b" "mode=queue&name=resume&value=$b" \
  "mode=queue&name=priority&value=$c&value2=2" "mode=queue&name=delete&value=$b&del_files=1" \
  "mode=history&name=delete&value=$b"; do
  n=$((n + 1))
  expect "the NZB key on $mode: 403 API Key Incorrect" test "$(refused "nzb-key-$n" "$WEB_URL/api?$mode&apikey=$nzb_key&output=json")" = "403 API Key Incorrect"
  expect "no key on $mode: 403 API Key Required" test "$(refused "no-key-$n" "$WEB_URL/api?$mode&output=json")" = "403 API Key Required"
done
expect "none of them changed anything: A Downloading, B and C Queued, the queue not paused" \
  test "$(status_of "$a") $(status_of "$b") $(status_of "$c") $(sab mode=queue | jq -r .queue.paused)" = "Downloading Queued Queued false"

answer=$(act "mode=queue&name=delete&value=$b&del_files=1")
echo "$answer" > "$d/delete-b.json"
expect "queue delete of B with del_files answers {\"status\":true,\"nzo_ids\":[B]}" answer_is "$answer" "{\"status\":true,\"nzo_ids\":[\"$b\"]}"
expect "B is in neither the queue nor history" test "$(job_state "$b")" = none
expect "B never ran: none of its articles was asked for" test "$(fetched_of b-mid.bin)" = "$b_fetched"

work_of_a=$(ls "$WEB_WORK")
expect "A has one work directory ($work_of_a)" test "$(echo "$work_of_a" | wc -l | tr -d ' ')" = 1 -a -d "$WEB_WORK/$work_of_a"
answer=$(act "mode=queue&name=delete&value=$a&del_files=1")
echo "$answer" > "$d/delete-a.json"
expect "queue delete of the active A answers {\"status\":true,\"nzo_ids\":[A]}" answer_is "$answer" "{\"status\":true,\"nzo_ids\":[\"$a\"]}"
expect "A is in neither the queue nor history" test "$(job_state "$a")" = none
expect "A's work directory is gone" test ! -e "$WEB_WORK/$work_of_a"
expect "nothing of A was published" test ! -e "$WEB_COMPLETE/tv/Del.A"
expect "the next job, C, runs and completes" wait_until 90 state_is "$c" history:Completed
expect "C's folder holds c-mid.bin, byte for byte" folder_is_file "$WEB_COMPLETE/tv/Del.C" c-mid.bin
expect "history has C and nothing else of this round" \
  test "$(sab 'mode=history&limit=0' | jq -r --arg c "$c" '[.history.slots[] | select(.name | startswith("Del.")) | .nzo_id] | join(",")')" = "$c"
expect "the queue is empty and no work directory is left" test "$(sab mode=queue | jq '.queue.slots | length')" = 0 -a -z "$(ls -A "$WEB_WORK")"
finish
