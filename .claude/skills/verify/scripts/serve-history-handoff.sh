#!/usr/bin/env bash
# Journey: what Sonarr reads from `fusenet serve` while a download finishes, and what it does to
# remove one (feature: serve-history-handoff). A job added under the category tv is polled the way
# Sonarr polls, the queue and then history, every 100 ms, to its first Completed: every status seen
# is one of Sonarr's sixteen, the job is never in neither list once it was seen, and at that very
# poll history's `storage` is $WEB_COMPLETE/tv/<name>, `name` is the folder's name and the folder is
# the post, byte for byte, with the two payload files, which the poster named for a hash, under the
# folder's name (Some.Show.S01E01.mkv and .srt); the stage log says what was renamed, and with
# [downloads] permissions = "0750" in the file the folder and the folder in it are 750 and every file
# 640. Then the news servers' counts: server_stats lists the server with the articles it was asked for
# today (UTC) equal to the test server's own BODY counter, and the history header's four sizes agree.
# Sonarr then removes the folder itself and calls history delete with del_files=1 and archive=1: the
# row leaves history, is in the archive, and no work directory is left. A job whose articles no
# server has ends Failed with its work directory as `storage`. The server is stopped, the failure is
# made eight days old in the database, and the next start deletes the directory and keeps the row,
# which a retry downloads again. History delete with del_files=1 and archive=0 then takes the
# directory and the row. Needs:
#   FIXTURE=dod3-obfuscated-rar PAYLOAD="9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.mkv:2000000 9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.srt:30000" scripts/launch.sh --serve --serve-news --slow 150000
# Writes evidence/serve-history-handoff-*/ in the run directory, with every poll in polls.txt.
#
# usage: scripts/serve-history-handoff.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-history-handoff

stem=9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3
expect "this run serves dod3-obfuscated-rar (it serves '$FIXTURE')" test "$FIXTURE" = dod3-obfuscated-rar
expect "and two payload files named for a hash: the largest, $stem.mkv, and $stem.srt" \
  test "$(wc -c < "$RUN/payload/$stem.mkv")" = 2000000 -a -f "$RUN/payload/$stem.srt" -a "$(grep -c "  $stem\\." "$RUN/expected.sha256")" = 2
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
# modes_in DIR: DIR and everything in it, in byte order, as "d 750 sub" or "f 640 movie.bin": the kind, the mode and the path under DIR (. for DIR).
mode_of() { stat -c %a "$1" 2> /dev/null || stat -f %Lp "$1"; }
modes_in() {
  local path rel
  while IFS= read -r path; do
    rel=${path#"$1"}
    rel=${rel#/}
    echo "$([ -d "$path" ] && echo d || echo f) $(mode_of "$path") ${rel:-.}"
  done < <(find "$1" | LC_ALL=C sort)
}
statuses_of() { awk '{ sub(/^[a-z]+:/, "", $2); print $2 }' "$1/polls.txt" | sort -u | grep -v '^none$' | tr '\n' ' '; }
all_sonarr() { local s; for s in $(statuses_of "$1"); do case " $sonarr " in *" $s "*) ;; *) return 1 ;; esac; done; }

# --- a job that completes, with [downloads] permissions = "0750" in the file
name=Some.Show.S01E01
d=$RUN/evidence/serve-history-handoff-completed
mkdir -p "$d"
downloads_set permissions '"0750"'
expect "permissions = \"0750\" is in the [downloads] table of the file" test "$(table_value downloads permissions)" = 0750
expect "the reload is accepted (200)" test "$(reload_web)" = 200
call add -H "X-Api-Key: $key" -F "name=@$RUN/post.nzb;filename=$name.nzb;type=application/x-nzb" \
  "$WEB_URL/api?mode=addfile&cat=tv&priority=-100&output=json"
id=$(body add | jq -r '.nzo_ids[0] // empty')
expect "addfile answers one id" test -n "$id"
poll_job "$id" "$d"
expect "the poll ended on Completed" test "$(jq -r .status "$d/slot.json")" = Completed
# At that very poll: is the folder what history says it is, and is it whole?
storage=$(jq -r .storage "$d/slot.json")
tree_equals_expected_renamed "$storage" "$stem" "$name" > "$d/folder-at-completed.txt" 2>&1
echo "$?" > "$d/folder-at-completed.status"
modes_in "$storage" > "$d/modes-at-completed.txt"
expect "at the first Completed, history's storage is \$WEB_COMPLETE/tv/$name" test "$storage" = "$WEB_COMPLETE/tv/$name"
expect "at the first Completed, history's name is the folder's name" \
  test "$(jq -r .name "$d/slot.json")" = "$(basename "$storage")"
expect "at the first Completed, the folder holds exactly the post's files, byte for byte, the two payload files under the folder's name" \
  test "$(cat "$d/folder-at-completed.status")" = 0 -a "$(grep -c ': OK$' "$d/folder-at-completed.txt")" = "$(wc -l < "$RUN/expected.sha256" | tr -d ' ')" -a "$(grep -c FAILED "$d/folder-at-completed.txt")" = 0
expect "shh-rename: $name.mkv and $name.srt are in the folder, and no file still has the random stem" \
  test -f "$storage/$name.mkv" -a -f "$storage/$name.srt" -a -z "$(find "$storage" -name "$stem*")"
expect "shh-rename: the stage log's Moving entry says what was renamed, one action for each" \
  test "$(jq -r '[.stage_log[] | select(.name == "Moving") | .actions[] | select(startswith("Renamed "))] | sort | join("|")' "$d/slot.json")" = "Renamed $stem.mkv to $name.mkv|Renamed $stem.srt to $name.srt"
expect "shh-permissions: at the first Completed the folder and sub are 750" \
  sh -c "grep -qx 'd 750 \.' '$d/modes-at-completed.txt' && grep -qx 'd 750 sub' '$d/modes-at-completed.txt' && ! grep '^d ' '$d/modes-at-completed.txt' | grep -qv '^d 750 '"
expect "shh-permissions: and every one of the $(wc -l < "$RUN/expected.sha256" | tr -d ' ') files is 640" \
  test "$(grep -c '^f ' "$d/modes-at-completed.txt")" = "$(wc -l < "$RUN/expected.sha256" | tr -d ' ')" -a "$(grep '^f ' "$d/modes-at-completed.txt" | grep -vc '^f 640 ')" = 0
expect "at the first Completed, the category is tv" test "$(jq -r .category "$d/slot.json")" = tv
echo "statuses seen: $(statuses_of "$d")" | tee "$d/statuses.txt"
expect "every status seen is one of Sonarr's sixteen" all_sonarr "$d"
expect "the job was seen downloading, and then Completed" \
  sh -c "grep -q ' queue:Downloading\$' '$d/polls.txt' && tail -1 '$d/polls.txt' | grep -q ' history:Completed\$'"
expect "the job was never in neither list once it was seen" test "$(cat "$d/gaps.txt")" = 0
expect "the work directory is gone" test -z "$(ls -A "$WEB_WORK")"
expect "the queue is empty" test "$(sab mode=queue | jq '.queue.slots | length')" = 0

# What the news server sent, counted by the day it was sent (UTC), as exportarr and the apps read it.
# The test server's own counter is what the job asked it for, and it refreshes every 100 ms.
stats_fresh
today=$(date -u +%Y-%m-%d)
asked=$(counter bodies)
sab mode=server_stats | jq . > "$d/server-stats.json"
sab 'mode=history&limit=1' | jq '.history | {total_size, month_size, week_size, day_size}' > "$d/history-sizes.json"
# to_units of a byte count: 1024s, one decimal from M up, no B.
to_units() { awk -v n="$1" 'BEGIN { for (e = 0; n >= 1024 && e < 5; e++) n /= 1024; split(",K,M,G,T,P", unit, ","); if (e == 0) printf "%.0f\n", n; else printf "%.*f %s\n", (e > 1), n, unit[e + 1] }'; }
sent=$(jq '.servers["127.0.0.1"].total' "$d/server-stats.json")
expect "shh-stats: server_stats lists the one server, 127.0.0.1, with total > 0 (it sent $sent bytes)" \
  test "$(jq -r '.servers | keys | join(",")' "$d/server-stats.json")" = 127.0.0.1 -a "$sent" -gt 0
expect "shh-stats: its articles_tried for today ($today UTC) is the $asked BODY requests the news server counted" \
  test "$(jq --arg day "$today" '.servers["127.0.0.1"].articles_tried[$day]' "$d/server-stats.json")" = "$asked"
expect "shh-stats: its total, month, week and day are one number, and so are the sums over all servers" \
  test "$(jq -c '[.servers["127.0.0.1"] | .total, .month, .week, .day] | unique | length' "$d/server-stats.json")" = 1 \
    -a "$(jq -c '[.total, .month, .week, .day] | unique | length' "$d/server-stats.json")" = 1 -a "$(jq .total "$d/server-stats.json")" = "$sent"
expect "shh-stats: the history header's total_size, month_size, week_size and day_size are one value, not \"0\" ($(jq -r .total_size "$d/history-sizes.json"))" \
  test "$(jq -c '[.total_size, .month_size, .week_size, .day_size] | unique | length' "$d/history-sizes.json")" = 1 -a "$(jq -r .total_size "$d/history-sizes.json")" != 0
expect "shh-stats: and it is the $sent bytes as to_units writes them ($(to_units "$sent"))" \
  test "$(jq -r .total_size "$d/history-sizes.json")" = "$(to_units "$sent")"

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

# The server is off while the failure turns eight days old: the next start deletes the files, keeps
# the row, and a retry fetches it all again.
said=$(jq -r .fail_message "$d/slot.json")
expect "shh-partials: the failure names no folder in words, which storage does" \
  test -n "$said" -a "${said#*"$WEB_WORK"}" = "$said"
expect "the server stops on SIGTERM" stop_web
python3 -I -c 'import os, sqlite3, sys, time
os.utime(sys.argv[3] + "/journal", (time.time() - 8 * 86400,) * 2)
connection = sqlite3.connect(sys.argv[1])
connection.execute("UPDATE job SET finished = finished - 8 * 86400 WHERE nzo_id = ?", (sys.argv[2],))
connection.commit()' "$WEB_DIR/fusenet.db" "$gone" "$storage"
expect "and leaves the work directory" test -d "$storage"
start_web
expect "the server starts again" wait_web_ready
expect "shh-partials: the work directory of the job that failed eight days ago is deleted" \
  wait_until 30 test ! -e "$storage"
expect "shh-partials: its row is still in history, Failed for the same reason" \
  test "$(sab 'mode=history&limit=0' | jq -r --arg id "$gone" '.history.slots[] | select(.nzo_id == $id) | "\(.status) \(.fail_message)"')" = "Failed $said"
gone=$(sab "mode=retry&value=$gone" | jq -r '.nzo_id // empty')
expect "shh-partials: a retry makes a new job of the stored NZB" test -n "$gone"
poll_job "$gone" "$d"
expect "shh-partials: which runs, and fails as the first did, with a work directory again" \
  test "$(jq -r '"\(.status) \(.fail_message)"' "$d/slot.json")" = "Failed $said" -a -d "$storage"
call remove-gone -G -H "X-Api-Key: $key" --data-urlencode mode=history --data-urlencode name=delete \
  --data-urlencode "value=$gone" --data-urlencode del_files=1 --data-urlencode archive=0 \
  --data-urlencode output=json "$WEB_URL/api"
expect "history delete with del_files=1 and archive=0 answers {\"status\":true}" \
  test "$(body remove-gone | jq -c .)" = '{"status":true}'
expect "the work directory is gone" test ! -e "$storage" -a -z "$(ls -A "$WEB_WORK")"
expect "the row is in neither history nor the archive" \
  test "$(history_rows "$gone")" = 0
finish
