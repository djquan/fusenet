#!/usr/bin/env bash
# Journey: what Sonarr reads from `fusenet serve` while a download finishes, and what it does to
# remove one (feature: serve-history-handoff). A job added under the category tv is polled the way
# Sonarr polls, the queue and then history, every 100 ms, to its first Completed: every status seen
# is one of Sonarr's sixteen, the job is never in neither list once it was seen, and at that very
# poll history's `storage` is $WEB_COMPLETE/tv/<name>, `name` is the folder's name and the folder is
# the post, byte for byte. Sonarr then removes the folder itself and calls history delete with
# del_files=1 and archive=1: the row leaves history, is in the archive, and no work directory is
# left. A job whose articles no server has ends Failed with its work directory as `storage`, and
# history delete with del_files=1 and archive=0 takes the directory and the row. Needs:
#   FIXTURE=dod3-obfuscated-rar scripts/launch.sh --serve --serve-news --slow 40000
# Writes evidence/serve-history-handoff-*/ in the run directory, with every poll in polls.txt.
#
# usage: scripts/serve-history-handoff.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-history-handoff

expect "this run serves dod3-obfuscated-rar (it serves '$FIXTURE')" test "$FIXTURE" = dod3-obfuscated-rar
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-history-handoff.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }

key=$(web_key)
sonarr="Grabbing Queued Paused Checking Downloading QuickCheck Verifying Repairing Fetching Extracting Moving Running Completed Failed Deleted Propagating"
call() { # LABEL curl-args...
  local label=$1
  shift
  "$here/capture.sh" "serve-history-handoff-$label" -- curl -s -m 30 "$@" > /dev/null
}
body() { cat "$RUN/evidence/serve-history-handoff-$1/stdout.txt"; }

# poll_job ID DIR: reads the queue and then history, both filtered to category=tv as Sonarr does,
# every 100 ms, until the job is Completed or Failed in history (or 120 s). Every poll is a line of
# DIR/polls.txt: the time, and where the job was. When it stops, the slot of that poll is DIR/slot.json,
# and DIR/gaps.txt says how often the job was in neither list after it had been seen.
poll_job() {
  local id=$1 d=$2 queue history slot where seen=0 gaps=0 end=$((SECONDS + 120))
  : > "$d/polls.txt"
  while [ "$SECONDS" -lt "$end" ]; do
    queue=$(sab 'mode=queue&category=tv')
    history=$(sab 'mode=history&category=tv')
    slot=$(jq -c --arg id "$id" '.queue.slots[]? | select(.nzo_id == $id)' <<< "$queue")
    where=queue
    if [ -z "$slot" ]; then
      slot=$(jq -c --arg id "$id" '.history.slots[]? | select(.nzo_id == $id)' <<< "$history")
      where=history
    fi
    if [ -z "$slot" ]; then
      echo "$(date +%H:%M:%S) none" >> "$d/polls.txt"
      if [ "$seen" = 1 ]; then gaps=$((gaps + 1)); fi
    else
      seen=1
      echo "$(date +%H:%M:%S) $where:$(jq -r .status <<< "$slot")" >> "$d/polls.txt"
      if [ "$where" = history ]; then
        case $(jq -r .status <<< "$slot") in
          Completed | Failed)
            echo "$slot" | jq . > "$d/slot.json"
            echo "$gaps" > "$d/gaps.txt"
            return 0 ;;
        esac
      fi
    fi
    sleep 0.1
  done
  echo "$gaps" > "$d/gaps.txt"
  return 1
}
statuses_of() { awk '{ sub(/^[a-z]+:/, "", $2); print $2 }' "$1/polls.txt" | sort -u | grep -v '^none$' | tr '\n' ' '; }
all_sonarr() { local s; for s in $(statuses_of "$1"); do case " $sonarr " in *" $s "*) ;; *) return 1 ;; esac; done; }

# --- a job that completes
name=Some.Show.S01E01
d=$RUN/evidence/serve-history-handoff-completed
mkdir -p "$d"
call add -H "X-Api-Key: $key" -F "name=@$RUN/post.nzb;filename=$name.nzb;type=application/x-nzb" \
  "$WEB_URL/api?mode=addfile&cat=tv&priority=-100&output=json"
id=$(body add | jq -r '.nzo_ids[0] // empty')
expect "addfile answers one id" test -n "$id"
poll_job "$id" "$d"
expect "the poll ended on Completed" test "$(jq -r .status "$d/slot.json")" = Completed
# At that very poll: is the folder what history says it is, and is it whole?
storage=$(jq -r .storage "$d/slot.json")
tree_equals_expected "$storage" > "$d/folder-at-completed.txt" 2>&1
expect "at the first Completed, history's storage is \$WEB_COMPLETE/tv/$name" test "$storage" = "$WEB_COMPLETE/tv/$name"
expect "at the first Completed, history's name is the folder's name" \
  test "$(jq -r .name "$d/slot.json")" = "$(basename "$storage")"
expect "at the first Completed, the folder holds exactly the post's files, byte for byte" \
  test "$(grep -c ': OK$' "$d/folder-at-completed.txt")" = "$(wc -l < "$RUN/expected.sha256" | tr -d ' ')" -a "$(grep -c FAILED "$d/folder-at-completed.txt")" = 0
expect "at the first Completed, the category is tv" test "$(jq -r .category "$d/slot.json")" = tv
echo "statuses seen: $(statuses_of "$d")" | tee "$d/statuses.txt"
expect "every status seen is one of Sonarr's sixteen" all_sonarr "$d"
expect "the job was seen downloading, and then Completed" \
  sh -c "grep -q ' queue:Downloading\$' '$d/polls.txt' && tail -1 '$d/polls.txt' | grep -q ' history:Completed\$'"
expect "the job was never in neither list once it was seen" test "$(cat "$d/gaps.txt")" = 0
expect "the work directory is gone" test -z "$(ls -A "$WEB_WORK")"
expect "the queue is empty" test "$(sab mode=queue | jq '.queue.slots | length')" = 0

# Sonarr's removal: it deletes the folder itself, then asks for the row to go, with the files.
rm -rf "$storage"
call remove -G -H "X-Api-Key: $key" --data-urlencode mode=history --data-urlencode name=delete \
  --data-urlencode "value=$id" --data-urlencode del_files=1 --data-urlencode archive=1 \
  --data-urlencode output=json "$WEB_URL/api"
expect "history delete with del_files=1 and archive=1 answers {\"status\":true}, though the folder is already gone" \
  test "$(body remove | jq -c .)" = '{"status":true}'
expect "the row is gone from history" test "$(sab 'mode=history&limit=0' | jq --arg id "$id" '[.history.slots[] | select(.nzo_id == $id)] | length')" = 0
expect "the row is in the archive, still Completed" \
  test "$(sab 'mode=history&limit=0&archive=1' | jq -r --arg id "$id" '[.history.slots[] | select(.nzo_id == $id) | .status] | join(",")')" = Completed
expect "no work directory is left" test -z "$(ls -A "$WEB_WORK")"
expect "the category folder is left alone, empty" test -d "$WEB_COMPLETE/tv" -a -z "$(ls -A "$WEB_COMPLETE/tv")"

# --- a job whose articles no server has
cat > "$RUN/gone.nzb" <<'NZB'
<?xml version="1.0" encoding="UTF-8"?>
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">
 <file poster="poster@news.verify" date="1700000000" subject="&quot;gone.bin&quot; yEnc (1/2)">
  <groups><group>alt.binaries.fusenet.test</group></groups>
  <segments>
   <segment bytes="50000" number="1">gone.1@nowhere.test</segment>
   <segment bytes="50000" number="2">gone.2@nowhere.test</segment>
  </segments>
 </file>
</nzb>
NZB
name=Gone.Articles.S01E02
d=$RUN/evidence/serve-history-handoff-failed
mkdir -p "$d"
call add-gone -H "X-Api-Key: $key" -F "name=@$RUN/gone.nzb;filename=$name.nzb;type=application/x-nzb" \
  "$WEB_URL/api?mode=addfile&cat=tv&output=json"
gone=$(body add-gone | jq -r '.nzo_ids[0] // empty')
expect "addfile answers one id for the NZB with no articles" test -n "$gone"
poll_job "$gone" "$d"
expect "the poll ended on Failed" test "$(jq -r .status "$d/slot.json")" = Failed
storage=$(jq -r .storage "$d/slot.json")
echo "statuses seen: $(statuses_of "$d")" | tee "$d/statuses.txt"
expect "every status seen is one of Sonarr's sixteen" all_sonarr "$d"
expect "the job was never in neither list once it was seen" test "$(cat "$d/gaps.txt")" = 0
expect "the failed job says why" test -n "$(jq -r .fail_message "$d/slot.json")"
expect "its storage is its work directory, under \$WEB_WORK, and it is there" \
  sh -c "case '$storage' in '$WEB_WORK'/*) test -d '$storage' ;; *) false ;; esac"
expect "nothing was published to the category folder" test -z "$(ls -A "$WEB_COMPLETE/tv")"
call remove-gone -G -H "X-Api-Key: $key" --data-urlencode mode=history --data-urlencode name=delete \
  --data-urlencode "value=$gone" --data-urlencode del_files=1 --data-urlencode archive=0 \
  --data-urlencode output=json "$WEB_URL/api"
expect "history delete with del_files=1 and archive=0 answers {\"status\":true}" \
  test "$(body remove-gone | jq -c .)" = '{"status":true}'
expect "the work directory is gone" test ! -e "$storage" -a -z "$(ls -A "$WEB_WORK")"
expect "the row is in neither history nor the archive" \
  test "$(history_rows "$gone")" = 0
finish
