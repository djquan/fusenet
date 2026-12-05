#!/usr/bin/env bash
# Journey: `[downloads] no_dupes` through the real server (plan HP14, feature: serve-dupes). A job
# completes, then the same NZB is added under each policy, which the journey sets in the config file
# and has the server read again: pause adds it paused and labelled DUPLICATE, discard answers
# {"status":false,"nzo_ids":[]}, fail answers an id and a Failed history row that says `Duplicate
# NZB`, tag labels it and pauses nothing. A duplicate of a job that waits in the queue is an
# ALTERNATIVE, paused. Needs:
#   scripts/launch.sh --serve --serve-news
# Everything is sent with the full key. Writes evidence/serve-dupes-*/ in the run directory.
#
# usage: scripts/serve-dupes.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-dupes

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-dupes.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }
key=$(web_key)
expect "the server has an engine with the test server in it (launched with --serve-news)" \
  test "$(curl -s -m 20 -H "X-Api-Key: $key" "$WEB_URL/native/v1/status" | jq -c '[.engine.running, .engine.servers]')" = '[true,["127.0.0.1"]]'

policy=
set_policy() {
  if [ -z "$policy" ]; then
    sed -i "s|^complete_dir = .*|&\nno_dupes = \"$1\"|" "$WEB_DIR/config.toml"
  else
    sed -i "s|^no_dupes = \"$policy\"|no_dupes = \"$1\"|" "$WEB_DIR/config.toml"
  fi
  policy=$1
  [ "$(curl -s -m 20 -o /dev/null -w '%{http_code}' -X POST -H "X-Api-Key: $key" "$WEB_URL/native/v1/reload")" = 200 ]
}

# add LABEL FILE NAME [QUERY]: addfile of FILE as NAME, the answer under evidence/serve-dupes-LABEL/.
add() {
  "$here/capture.sh" "serve-dupes-$1" -- curl -s -m 30 -H "X-Api-Key: $key" \
    -F "name=@$2;filename=$3.nzb;type=application/x-nzb" "$WEB_URL/api?mode=addfile&cat=tv&${4:-x=1}&output=json" > /dev/null
}
answer() { jq -c . "$RUN/evidence/serve-dupes-$1/stdout.txt"; }
id_of() { jq -r '.nzo_ids[0] // empty' "$RUN/evidence/serve-dupes-$1/stdout.txt"; }
queue_slot() { sab mode=queue | jq -c --arg id "$1" '.queue.slots[]? | select(.nzo_id == $id)'; }
queue_total() { sab mode=queue | jq '.queue.noofslots'; }
history_total() { sab 'mode=history&limit=0' | jq '.history.noofslots'; }
in_queue() { [ "$(queue_slot "$1" | jq -r '[.status, (.labels | join(","))] | join(" ")')" = "$2" ]; }

# --- a job that completes, and then the queue is held so that what comes next stays where it is
set_policy pause
expect "no_dupes = pause is read" test "$policy" = pause
add first "$RUN/post.nzb" Dup.Journey
first=$(id_of first)
wait_until 120 state_is "$first" history:Completed
expect "the first job completes in history" tree_equals_expected "$WEB_COMPLETE/tv/Dup.Journey"
expect "the queue is paused as a whole" test "$(sab mode=pause | jq -r .status)" = true

# --- pause: the same NZB again is paused and labelled DUPLICATE
add pause "$RUN/post.nzb" Dup.Journey
pause=$(id_of pause)
expect "pause: a duplicate of a completed job is added, one id" test -n "$pause"
expect "pause: its slot is Paused and labelled DUPLICATE" in_queue "$pause" 'Paused DUPLICATE'
add renamed "$RUN/post.nzb" Another.Name
expect "pause: the same bytes under another name: Paused DUPLICATE" in_queue "$(id_of renamed)" 'Paused DUPLICATE'

# --- discard
set_policy discard
before="$(queue_total) $(history_total)"
add discard "$RUN/post.nzb" Dup.Journey
expect "discard: a duplicate of a completed job answers {\"status\":false,\"nzo_ids\":[]}" \
  test "$(answer discard)" = '{"status":false,"nzo_ids":[]}'
expect "discard: nothing was added to the queue or to history" test "$(queue_total) $(history_total)" = "$before"

# --- fail
set_policy fail
add fail "$RUN/post.nzb" Dup.Journey
fail=$(id_of fail)
expect "fail: an id is answered" test -n "$fail"
slot_of "$fail" | jq . > "$RUN/evidence/serve-dupes-fail.json"
expect "fail: the job is in history as Failed with the message Duplicate NZB, and can be retried" \
  test "$(jq -r '[.status, .fail_message, .retry] | join(" ")' "$RUN/evidence/serve-dupes-fail.json")" = 'Failed Duplicate NZB true'
expect "fail: it is not in the queue" test "$(queue_slot "$fail")" = ''

# --- tag
set_policy tag
add tag "$RUN/post.nzb" Dup.Journey
expect "tag: labelled DUPLICATE and not paused (the queue's own pause leaves it Queued)" in_queue "$(id_of tag)" 'Queued DUPLICATE'

# --- a duplicate of a job in the queue is an alternative
set_policy discard
sed 's|</nzb>|<!-- a variant, other bytes --></nzb>|' "$RUN/post.nzb" > "$RUN/variant.nzb"
add waiting "$RUN/variant.nzb" Waiting.Journey 'priority=-2'
expect "a job that is no duplicate has no label" in_queue "$(id_of waiting)" 'Paused '
add alternative "$RUN/variant.nzb" Waiting.Journey 'priority=-2'
expect "discard: a duplicate of a queued job is added, Paused and ALTERNATIVE" in_queue "$(id_of alternative)" 'Paused ALTERNATIVE'
add alternative2 "$RUN/variant.nzb" Other.Name 'priority=-2'
expect "an alternative is not what the next add is compared with, the job is: ALTERNATIVE again" \
  in_queue "$(id_of alternative2)" 'Paused ALTERNATIVE'

# --- tag against a job in the queue: an alternative that is not paused
set_policy tag
add tagged-queue "$RUN/variant.nzb" Waiting.Journey 'priority=-100'
expect "tag: a duplicate of a queued job is labelled ALTERNATIVE and not paused (the queue's own pause leaves it Queued)" \
  in_queue "$(id_of tagged-queue)" 'Queued ALTERNATIVE'

# --- history's series key, from a name that names an episode
set_policy off
sed 's|</nzb>|<!-- an episode, other bytes --></nzb>|' "$RUN/post.nzb" > "$RUN/episode.nzb"
expect "the queue is resumed" test "$(sab mode=resume | jq -r .status)" = true
add series "$RUN/episode.nzb" Show.S01E01.720p
series=$(id_of series)
wait_until 120 state_is "$series" history:Completed
expect "history's duplicate_key is the series key of the name, show/1/1" \
  test "$(slot_of "$series" | jq -r .duplicate_key)" = show/1/1
expect "a name that names no episode has none: null" \
  test "$(slot_of "$first" | jq -r .duplicate_key)" = null
finish
