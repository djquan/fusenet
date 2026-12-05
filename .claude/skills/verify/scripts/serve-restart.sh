#!/usr/bin/env bash
# Journey: `fusenet serve` is killed at each of the places where a crash leaves a state worth
# restarting from, and the job ends Completed under the same id (feature: serve-restart, plan HP2).
# For each crash point the journey starts the server with FUSENET_CRASH_AT=<point>, adds a job, and
# waits for the process to abort (SIGABRT, exit 134) before the job completed, and reads the disk
# for what plan HP2's table says a crash there leaves (no folder yet, a half-filled folder, a full
# one). Then it starts the server again, with no crash point and the same boot id, and asserts: the
# same nzo_id ends Completed, the folder is the post byte for byte, history has one row for it, and
# no work directory is left. The points are the server's own and the engine's (after_first_submit_commit,
# mid_post, mid_publish, after_wait_ok, after_post_step_commit, after_acknowledge, mid_rename,
# before_outcome_commit). mid_rename sits in the loop over the renames a job's server step makes,
# and no job plans a rename until M5's deobfuscation, so it cannot fire from here: the journey says
# SKIP for it and asserts the job completes. Needs the second build, with the crash points:
#   PAYLOAD="a.bin:900000 b.bin:300000 c.bin:12345" scripts/launch.sh --serve --serve-news --serve-crash-points --slow 300000
# The journey stops the server the launch started (SIGTERM) and runs its own, one for each start; the
# last one is left running, and web.pid is its pid, so cleanup stops it. Writes
# evidence/serve-restart-<point>/ in the run directory.
#
# usage: scripts/serve-restart.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-restart

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-restart.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news --serve-crash-points" >&2; exit 2; }
expect "the server is the build with crash points ($FUSENET)" test "$FUSENET" = "$TARGET/crash-points/debug/fusenet"

key=$(web_key)
want_files=$(wc -l < "$RUN/expected.sha256" | tr -d ' ')

# crash_left POINT NAME: is the disk what plan HP2's table says a crash at POINT leaves, before the restart?
crash_left() {
  local folder=$WEB_COMPLETE/tv/$2 n
  case $1 in
    after_first_submit_commit) [ ! -e "$folder" ] && [ -z "$(ls -A "$WEB_WORK" 2> /dev/null)" ] ;;
    mid_post) [ ! -e "$folder" ] && [ -n "$(ls -A "$WEB_WORK" 2> /dev/null)" ] ;;
    mid_publish)
      n=$(ls "$folder" 2> /dev/null | wc -l)
      [ "$n" -ge 1 ] && [ "$n" -lt "$want_files" ] && [ -n "$(ls -A "$WEB_WORK" 2> /dev/null)" ] ;;
    *) tree_equals_expected "$folder" ;;
  esac
}
tuning=(FUSENET_TEST_TUNING=quick FUSENET_BOOT_ID=boot-1)
points="after_first_submit_commit mid_post mid_publish after_wait_ok after_post_step_commit after_acknowledge mid_rename before_outcome_commit"
unreachable="mid_rename"

expect "the server the launch started stops on SIGTERM" stop_web

rows=0
for point in $points; do
  d=$RUN/evidence/serve-restart-$point
  mkdir -p "$d"
  name=Crash.$point

  start_web "${tuning[@]}" FUSENET_CRASH_AT="$point"
  expect "$point: the server starts with FUSENET_CRASH_AT=$point" wait_web_ready
  pid=$(cat "$RUN/web.pid")
  curl -s -m 20 -H "X-Api-Key: $key" -F "name=@$RUN/post.nzb;filename=$name.nzb;type=application/x-nzb" \
    "$WEB_URL/api?mode=addfile&cat=tv&output=json" > "$d/add.json"
  id=$(jq -r '.nzo_ids[0] // empty' "$d/add.json")
  expect "$point: addfile answers one id" test -n "$id"
  rows=$((rows + 1))

  # Watch the job until the process ends, or the job does.
  : > "$d/states.txt"
  last=
  end=$((SECONDS + 90))
  while kill -0 "$pid" 2> /dev/null && [ "$SECONDS" -lt "$end" ]; do
    state=$(job_state "$id")
    if kill -0 "$pid" 2> /dev/null; then
      last=$state
      echo "$state" >> "$d/states.txt"
      if [ "$state" = history:Completed ]; then break; fi
    fi
    sleep 0.1
  done
  uniq "$d/states.txt" > "$d/states-changes.txt"

  if kill -0 "$pid" 2> /dev/null; then
    # The point never fired. For the one point no job can reach yet, that is the answer; anywhere else it is a failure.
    case " $unreachable " in
      *" $point "*)
        echo "SKIP  $point: no job plans a rename before M5, so the point is never reached; the job completes instead" | tee -a "$RESULT"
        expect "$point: the job completes with the point set" test "$last" = history:Completed
        expect "$point: the folder is the post, byte for byte" tree_equals_expected "$WEB_COMPLETE/tv/$name"
        stop_web ;;
      *)
        expect "$point: the process aborted at the point" false
        stop_web ;;
    esac
    continue
  fi

  code=$(wait_web_exit "$pid" 20)
  echo "$code" > "$d/exit-code.txt"
  expect "$point: the process died of SIGABRT (exit 134)" test "$code" = 134
  expect "$point: no poll saw the job Completed (the last state seen: ${last:-none})" test "$last" != history:Completed
  find "$WEB_WORK" "$WEB_COMPLETE/tv/$name" 2>&1 | sed "s|$RUN/||" | sort > "$d/left-by-the-crash.txt"
  expect "$point: the crash left what the plan says (see left-by-the-crash.txt)" crash_left "$point" "$name"

  # Again, with no crash point and the same boot id.
  start_web "${tuning[@]}"
  expect "$point: the server starts again" wait_web_ready
  expect "$point: the same id ends Completed" wait_until 120 state_is "$id" history:Completed
  slot_of "$id" | jq . > "$d/slot.json"
  expect "$point: the id is the one the add answered" test "$(jq -r .nzo_id "$d/slot.json")" = "$id"
  expect "$point: storage is \$WEB_COMPLETE/tv/$name" test "$(jq -r .storage "$d/slot.json")" = "$WEB_COMPLETE/tv/$name"
  expect "$point: the folder is the post, byte for byte" tree_equals_expected "$WEB_COMPLETE/tv/$name"
  expect "$point: one history row for the job, none archived" test "$(history_rows "$id")" = 1
  expect "$point: history holds $rows rows in all, one for each job so far" \
    test "$(sab 'mode=history&limit=0' | jq '.history.slots | length')" = "$rows"
  expect "$point: the queue is empty" test "$(sab mode=queue | jq '.queue.slots | length')" = 0
  expect "$point: no work directory is left" test -z "$(ls -A "$WEB_WORK")"
  expect "$point: the category folder holds only finished jobs' folders" \
    test "$(ls "$WEB_COMPLETE/tv" | wc -l | tr -d ' ')" = "$rows"
  stop_web
done

# Leave a server running for cleanup, as the launch would.
start_web "${tuning[@]}"
expect "a last server is up, for cleanup to stop" wait_web_ready
finish
