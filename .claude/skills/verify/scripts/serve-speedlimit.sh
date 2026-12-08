#!/usr/bin/env bash
# Journey: what an app does to the download speed of `fusenet serve` through the SABnzbd API with the
# full key (feature: serve-speedlimit, plan HP15 and M5). The journey puts bandwidth_max = "1MB/s" into the
# [downloads] table of the server's config file and reloads it, adds the post (one 40 MB file in 50000
# byte articles) and sets, while the job runs:
#   - config&name=speedlimit&value=50 (a percent of bandwidth_max: 500000 B/s), then value=2M (bytes,
#     in 1024s: 2097152 B/s), then value=25% (250000 B/s). After each, the queue header and fullstatus
#     say speedlimit (the percent, at most 100) and speedlimit_abs (bytes a second) as strings, the
#     config file has rate_limit = what the limit comes to, and the news server's BODY counter, over
#     a window of 4 s that starts 2 s after the call, grew by the rate times 4 s, within a fifth;
#   - value=0 lifts it: the headers say 100 and 0, the file has no rate_limit, and the rest of the job,
#     which would take over a minute at 250 kB/s, completes within 30 s (it takes about a second);
#   - config&name=set_pause&value=1 pauses the queue for a minute: pause_int counts down from 1:00,
#     paused is true and status Paused, a job added meanwhile stays Queued and the news server is
#     asked for no article for 2 s; value=0 resumes: pause_int is 0 and the job completes.
# Needs:
#   PAYLOAD="big.bin:40000000" scripts/launch.sh --part-size 50000 --serve --serve-news
# Writes evidence/serve-speedlimit/ in the run directory (rates.txt has each window, counters.txt the
# pause's).
#
# usage: scripts/serve-speedlimit.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-speedlimit

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-speedlimit.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }
expect "this run serves one file of at least 30 MB (big.bin), in articles of 50000 bytes" \
  test "$(ls "$RUN/payload")" = big.bin -a "$(wc -c < "$RUN/payload/big.bin")" -ge 30000000 -a "$PART_SIZE" = 50000

d=$RUN/evidence/serve-speedlimit
mkdir -p "$d"
: > "$d/rates.txt"
: > "$d/counters.txt"

bodies() { counter bodies; }
bodies_grow() { [ "$(bodies)" -gt "$1" ]; }
answer_is() { [ "$(jq -c . <<< "$1")" = "$2" ]; }
header() { sab mode=queue | jq -r ".queue.$1"; }
rate_in_file() { sed -n 's/^rate_limit = //p' "$WEB_DIR/config.toml" | tr -d '"'; }
add() { # NAME: adds the post as NAME under tv and prints the id
  curl -s -m 20 -H "X-Api-Key: $(web_key)" -F "name=@$RUN/post.nzb;filename=$1.nzb;type=application/x-nzb" \
    "$WEB_URL/api?mode=addfile&cat=tv&output=json" | jq -r '.nzo_ids[0] // empty'
}
queue_is() { [ "$(slot_of "$1" | jq -r .status)" = "$2" ]; }
# seconds_of M:SS: the seconds in a pause_int, which is 0 when there is none.
seconds_of() { awk -F: '{ print ($2 == "") ? $1 : $1 * 60 + $2 }' <<< "$1"; }

# limit_is PERCENT ABS: the queue header and fullstatus both say so, as strings.
limit_is() {
  [ "$(header speedlimit) $(header speedlimit_abs)" = "$1 $2" ] \
    && [ "$(sab 'mode=fullstatus&skip_dashboard=1' | jq -r '.status | "\(.speedlimit) \(.speedlimit_abs)"')" = "$1 $2" ]
}

# measure SETTLE WINDOW: bytes a second the news server was asked for over WINDOW seconds, from SETTLE
# seconds on. Every article but the last of a file is PART_SIZE bytes, and the engine limits the bytes
# it decodes, so the growth of the BODY counter times the article size is the rate the limit holds.
measure() {
  local before after
  sleep "$1"
  stats_fresh
  before=$(bodies)
  sleep "$2"
  stats_fresh
  after=$(bodies)
  awk -v before="$before" -v after="$after" -v size="$PART_SIZE" -v window="$2" 'BEGIN { printf "%d\n", (after - before) * size / window }'
}
# within_a_fifth RATE LIMIT: the engine's own test of a limit holds a fifth either way, which the
# articles of 50000 bytes and the 100 ms the counter lags by leave room for.
within_a_fifth() { awk -v rate="$1" -v limit="$2" 'BEGIN { exit !(rate > limit * 0.8 && rate < limit * 1.2) }'; }

# held_at LABEL LIMIT: measures the rate and says what it was.
held_at() {
  local rate
  rate=$(measure 2 4)
  echo "$1: $rate B/s over 4 s, from 2 s after the call, for a limit of $2 B/s" >> "$d/rates.txt"
  expect "$1: the news server was asked for $rate B/s, within a fifth of $2" within_a_fifth "$rate" "$2"
}

# --- before any limit: the headers, and bandwidth_max put into the file by hand
expect "no limit yet: the queue header says speedlimit 100 and speedlimit_abs 0, pause_int 0, not paused" \
  test "$(header speedlimit) $(header speedlimit_abs) $(header pause_int) $(header paused)" = "100 0 0 false"
expect "the file names no rate_limit" test -z "$(rate_in_file)"
downloads_set bandwidth_max '"1MB/s"'
expect "bandwidth_max = \"1MB/s\" is in the [downloads] table of the file" test "$(table_value downloads bandwidth_max)" = 1MB/s
expect "the reload is accepted (200)" test "$(reload_web)" = 200

# --- ssl-percent: 50 is a percent of bandwidth_max, set before the job exists
answer=$(sab 'mode=config&name=speedlimit&value=50' | tee "$d/speedlimit-50.json")
expect "speedlimit value=50 answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "ssl-header: after 50, speedlimit is 50 and speedlimit_abs 500000, in the queue header and in fullstatus" limit_is 50 500000
expect "ssl-percent: the file names rate_limit 500KB/s" test "$(rate_in_file)" = 500KB/s
job=$(add Speed.Limited)
expect "addfile answers one id" test -n "$job"
expect "the job is Downloading" wait_until 30 queue_is "$job" Downloading
held_at "ssl-percent: 50 of 1MB/s" 500000

# --- ssl-absolute: 2M is 2 MiB a second, more than bandwidth_max, set while the job runs
answer=$(sab 'mode=config&name=speedlimit&value=2M' | tee "$d/speedlimit-2M.json")
expect "speedlimit value=2M answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "ssl-header: after 2M, speedlimit_abs is 2097152 and speedlimit is 100, the most a percent is" limit_is 100 2097152
expect "ssl-absolute: the file names rate_limit 2MiB/s" test "$(rate_in_file)" = 2MiB/s
held_at "ssl-absolute: 2M" 2097152

# --- the limit goes down again, as a percent with its sign (%25)
answer=$(sab 'mode=config&name=speedlimit&value=25%25' | tee "$d/speedlimit-25pc.json")
expect "speedlimit value=25% answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "ssl-header: after 25%, speedlimit is 25 and speedlimit_abs 250000" limit_is 25 250000
expect "ssl-percent: the file names rate_limit 250KB/s" test "$(rate_in_file)" = 250KB/s
held_at "ssl-percent: 25% of 1MB/s" 250000
expect "the job is still Downloading, nowhere near done under a limit" queue_is "$job" Downloading
sab mode=queue | jq . > "$d/queue-limited.json"

# --- ssl-off: 0 lifts the limit, and what is left of the job goes in seconds
stats_fresh
remaining=$(( ($(articles_of big.bin) - $(bodies)) * PART_SIZE ))
echo "$remaining bytes of the job are left, $((remaining / 250000)) s at 250000 B/s" | tee "$d/lifted.txt"
expect "what is left would take over 60 s at 25%, so a finish under 30 s is the limit gone" test "$((remaining / 250000))" -gt 60
lifted=$SECONDS
answer=$(sab 'mode=config&name=speedlimit&value=0' | tee "$d/speedlimit-0.json")
expect "speedlimit value=0 answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "ssl-header: after 0, speedlimit is 100 and speedlimit_abs 0" limit_is 100 0
expect "ssl-off: the file names no rate_limit any more" test -z "$(rate_in_file)"
expect "ssl-off: the job completes" wait_until 30 state_is "$job" history:Completed
took=$((SECONDS - lifted))
echo "the rest of the job took $took s" >> "$d/lifted.txt"
expect "ssl-off: the rest of the job took under 30 s (it took $took s)" test "$took" -lt 30
expect "the folder holds big.bin, byte for byte" folder_is_file "$WEB_COMPLETE/tv/Speed.Limited" big.bin

# --- ssl-pause-int: set_pause pauses the queue for some minutes, and pause_int counts them down
answer=$(sab 'mode=config&name=set_pause&value=1' | tee "$d/set-pause-1.json")
expect "set_pause value=1 answers {\"status\":true}" answer_is "$answer" '{"status":true}'
left=$(header pause_int)
expect "ssl-pause-int: pause_int is 1:00 or 0:5x right after the call (it says $left)" \
  sh -c "echo '$left' | grep -Eq '^(1:00|0:5[0-9])\$'"
expect "ssl-pause-int: the queue header says paused, status Paused" \
  test "$(sab mode=queue | jq -c '[.queue.paused, .queue.status]')" = '[true,"Paused"]'
paused=$(add Speed.Paused)
expect "a job added under the pause gets an id" test -n "$paused"
expect "ssl-pause-int: what was in flight when the pause began has landed" stats_quiet 1
before=$(bodies)
sleep 2
stats_fresh
after=$(bodies)
echo "bodies: $before then $after after 2 s under the timed pause" | tee -a "$d/counters.txt"
expect "ssl-pause-int: the job stays Queued, and the server is asked for no article for 2 s" \
  test "$(slot_of "$paused" | jq -r .status)" = Queued -a "$before" = "$after"
later=$(header pause_int)
expect "ssl-pause-int: pause_int counts down ($left, then $later three seconds on)" \
  test "$(seconds_of "$later")" -lt "$(seconds_of "$left")" -a "$(seconds_of "$later")" -gt 0
sab mode=queue | jq . > "$d/queue-timed-pause.json"
answer=$(sab 'mode=config&name=set_pause&value=0' | tee "$d/set-pause-0.json")
expect "set_pause value=0 answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "ssl-pause-int: after 0, pause_int is 0 and the queue is not paused" \
  test "$(header pause_int) $(header paused)" = "0 false"
expect "ssl-pause-int: the server is asked for articles again" wait_until 20 bodies_grow "$after"
expect "ssl-pause-int: the job completes" wait_until 60 state_is "$paused" history:Completed
expect "its folder holds big.bin, byte for byte" folder_is_file "$WEB_COMPLETE/tv/Speed.Paused" big.bin

# --- leave nothing behind
for id in "$job" "$paused"; do
  sab "mode=history&name=delete&value=$id&del_files=1" > /dev/null
done
expect "both jobs are gone from history, and the queue is empty" \
  test "$(sab 'mode=history&limit=0' | jq '.history.slots | length')" = 0 -a "$(sab mode=queue | jq '.queue.slots | length')" = 0
expect "no work directory and no folder is left" test -z "$(ls -A "$WEB_WORK")" -a -z "$(ls -A "$WEB_COMPLETE/tv")"
finish
