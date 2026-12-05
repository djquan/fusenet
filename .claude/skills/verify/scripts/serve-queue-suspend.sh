#!/usr/bin/env bash
# Journey: the clocks of the queue of `fusenet serve` and a Force job under the queue's pause
# (feature: serve-queue-control, plan HP1's "From M4" column), through the SABnzbd API with the full
# key, with the plan's own clocks. A is a big job that runs for minutes; B and C are a second or two.
#   - B is added High a few seconds after A starts: A keeps the slot, because a higher priority waits
#     for A to have run 30 s with over 60 s left; B is Queued, and none of its articles is asked for;
#   - 30 s after A started with nothing else to wake the server, B takes the slot: A is Queued (not
#     Paused), its work directory is kept, B's articles are asked for and B completes;
#   - A goes on, and has fetched again at most the four articles that were in flight;
#   - mode=pause stops A in place (no article for 2 s); C is added with priority=2, Force, and completes
#     with the queue still paused, while A is Queued and none of its articles is asked for;
#   - mode=resume sends A on, and deleting A with del_files leaves no work directory.
# Needs:
#   PAYLOAD="a-big.bin:60000000 b-mid.bin:1000000 c-mid.bin:1000000" scripts/launch.sh --part-size 100000 --serve --serve-news --slow 100000
# (four connections of 100 kB/s each: A is 150 s of downloading and has 120 s left when B is added,
# B and C about 2.5 s each). Writes evidence/serve-queue-suspend/ in the run directory.
#
# usage: scripts/serve-queue-suspend.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-queue-suspend

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-queue-suspend.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }
expect "this run serves the three files of the post (a-big.bin, b-mid.bin, c-mid.bin)" \
  test "$(ls "$RUN/payload" | tr '\n' ' ')" = 'a-big.bin b-mid.bin c-mid.bin '

key=$(web_key)
d=$RUN/evidence/serve-queue-suspend
mkdir -p "$d"

nzb_of_file() { awk -v n="$1" '/<\/nzb>/ { next } /<file / { i++ } i == 0 || i == n { print } END { print "</nzb>" }' "$RUN/post.nzb"; }
nzb_of_file 1 > "$RUN/a.nzb"
nzb_of_file 2 > "$RUN/b.nzb"
nzb_of_file 3 > "$RUN/c.nzb"
expect "the three NZBs parse ($(articles_of a-big.bin), $(articles_of b-mid.bin) and $(articles_of c-mid.bin) articles)" \
  sh -c "for f in a b c; do '$FUSENET' inspect '$RUN'/\$f.nzb || exit 1; done"

add() { # NAME FILE [EXTRA QUERY]: adds the NZB under tv and prints the id
  curl -s -m 20 -H "X-Api-Key: $key" -F "name=@$RUN/$2.nzb;filename=$1.nzb;type=application/x-nzb" \
    "$WEB_URL/api?mode=addfile&cat=tv&output=json${3:+&$3}" | jq -r '.nzo_ids[0] // empty'
}
act() { sab "$1"; }
status_of() { sab mode=queue | jq -r --arg id "$1" '.queue.slots[] | select(.nzo_id == $id) | .status'; }
queue_is() { [ "$(status_of "$1")" = "$2" ]; }
answer_is() { [ "$(jq -c . <<< "$1")" = "$2" ]; }
bodies() { counter bodies; }
# stops SECONDS: the server's BODY counter holds one value for SECONDS, once what was in flight has landed.
stops() {
  local began=$SECONDS
  stats_quiet "$1" || { echo "bodies: still moving $((SECONDS - began)) s after the pause (wanted $1 s quiet)" >> "$d/counters.txt"; return 1; }
  echo "bodies: $(bodies), quiet for ${1} s after $((SECONDS - began - $1)) s for what was in flight to land" >> "$d/counters.txt"
}
# fetched_over N: the server has had more than N requests for A's articles
fetched_over() { [ "$(fetched_of a-big.bin)" -gt "$1" ]; }
# swapped: B has the slot and A waits for it, queued
swapped() { [ "$(status_of "$b")" = Downloading ] && [ "$(status_of "$a")" = Queued ]; }
# a_dir: A's work directory is the engine's, named by the SHA-256 of its NZB
a_dir=$WEB_WORK/$(shasum -a 256 "$RUN/a.nzb" | cut -d' ' -f1)

# --- the clocks: a higher priority takes the slot after 30 s, with nothing else to wake the server
a=$(add Pre.A a)
expect "the add answered an id" test -n "$a"
expect "queue: A is Downloading" wait_until 30 queue_is "$a" Downloading
started=$SECONDS
expect "A has fetched some articles" wait_until 30 fetched_over 10
b=$(add Pre.B b "priority=1")
expect "the add of B answered an id" test -n "$b"
expect "B is listed Queued, priority High" \
  test "$(sab mode=queue | jq -r --arg id "$b" '.queue.slots[] | select(.nzo_id == $id) | "\(.status) \(.priority)"')" = "Queued High"
sleep 4
expect "4 s on, A has kept the slot (it has run well under 30 s): A Downloading, B Queued" \
  test "$(status_of "$a") $(status_of "$b")" = "Downloading Queued"
expect "none of B's articles has been asked for" test "$(fetched_of b-mid.bin)" = 0
sab mode=queue | jq . > "$d/queue-before-preempt.json"

expect "A is stopped for B, within 45 s of A's start" wait_until $((45 - (SECONDS - started))) swapped
took=$((SECONDS - started))
echo "A was stopped for B $took s after it started" | tee "$d/preempt-time.txt"
expect "that was not before A had run 29 s" test "$took" -ge 29
sab mode=queue | jq . > "$d/queue-preempted.json"
expect "A is Queued, not Paused, in the queue (the queue's own pause is off)" \
  test "$(status_of "$a") $(sab mode=queue | jq -r .queue.paused)" = "Queued false"
expect "A's work directory is kept" test -d "$a_dir"
expect "B completes" wait_until 40 state_is "$b" history:Completed
expect "B's folder holds b-mid.bin, byte for byte" folder_is_file "$WEB_COMPLETE/tv/Pre.B" b-mid.bin
expect "A goes on: Downloading again" wait_until 20 queue_is "$a" Downloading
expect "A fetched again at most the four articles that were in flight" \
  test "$(( $(fetched_of a-big.bin) - $(asked_of a-big.bin) ))" -le 4

# --- Force under the queue's pause
answer=$(act mode=pause)
expect "mode=pause answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "the queue header says paused" test "$(sab mode=queue | jq -r .queue.paused)" = true
expect "the server is asked for no article for 2 s under the pause" stops 2
c=$(add Force.C c "priority=2")
expect "the add of C answered an id" test -n "$c"
expect "C, a Force job, completes with the queue paused" wait_until 40 state_is "$c" history:Completed
expect "the queue is still paused" test "$(sab mode=queue | jq -r .queue.paused)" = true
expect "C's folder holds c-mid.bin, byte for byte" folder_is_file "$WEB_COMPLETE/tv/Force.C" c-mid.bin
sab mode=queue | jq . > "$d/queue-after-force.json"
expect "A waits for the resume: Queued, not Paused" test "$(status_of "$a")" = Queued
expect "the server is asked for no article of A for 2 s while the queue is paused" stops 2

answer=$(act mode=resume)
expect "mode=resume answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "A goes on: Downloading again" wait_until 20 queue_is "$a" Downloading

# --- ending A without waiting for it
answer=$(act "mode=queue&name=delete&value=$a&del_files=1")
echo "$answer" > "$d/delete-a.json"
expect "queue delete of A answers {\"status\":true,\"nzo_ids\":[A]}" answer_is "$answer" "{\"status\":true,\"nzo_ids\":[\"$a\"]}"
expect "A is in neither list" test "$(job_state "$a")" = none
expect "no work directory is left" test -z "$(ls -A "$WEB_WORK")"
finish
