#!/usr/bin/env bash
# Journey: outages and a full disk hold jobs in the queue instead of failing them, and the jobs go
# on under the same ids when the cause is gone (feature: serve-hold, plan HP17 and HP20). The
# client's configuration is what breaks, never the test server's behaviour:
#   (a) the news server's password in the server's config file is wrong: once the refused login is
#       known nothing connects to the server again, neither a job nor a probe, since some providers
#       lock an account after repeated bad logins, and the jobs wait for the right password;
#   (b) its port is one nothing listens on;
#   (c) the file has no [[server]] at all (the jobs are added before any news server exists);
#   (d) the work and complete folders are on a small disk, which a filler file takes a part of: a
#       job that lists more than the disk has with it is held while a small one runs, and goes on
#       when the filler is removed. The filler takes a lock on /dev/shm first (flock on
#       /dev/shm/fusenet-disk-filler.lock, the one the tests' DiskFiller takes), and the size the
#       job lists is read after the filling, so nothing else on the machine can change the verdict
#       unless it takes or gives back more than half the filler.
# For (a) to (c), two jobs are added, both show Queued with the label that says why while the
# queue's own `paused` stays false, history stays as it was, and the ids stay the same; the file is
# put right and both complete under the same ids, byte for byte. Each break is made by restarting the
# server on the edited file. (a) and (c) are repaired by reloading the file (POST /native/v1/reload with
# the full key), which gives the running engine the right password or builds it, and probes the held
# queue at once, and assert the pid did not change; (b) is repaired by a restart. (d) restarts the
# server on a tmpfs directory under /dev/shm (and says SKIP when there is none). The filler and the
# directory are removed on every exit.
# Needs the second build, for the quick probe clock (FUSENET_TEST_TUNING=quick: a probe of held
# servers comes after 1 s, not 30 s):
#   scripts/launch.sh --serve --serve-news --serve-crash-points
# Writes evidence/serve-hold-*/ in the run directory.
#
# usage: scripts/serve-hold.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-hold

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-hold.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news --serve-crash-points" >&2; exit 2; }
expect "the server is the build with crash points ($FUSENET)" test "$FUSENET" = "$TARGET/crash-points/debug/fusenet"

config=$WEB_DIR/config.toml
key=$(web_key)
tuning=(FUSENET_TEST_TUNING=quick FUSENET_BOOT_ID=boot-1)
web_pid=$(cat "$RUN/web.pid")
cp "$config" "$RUN/config-before-serve-hold.toml"
held_servers='HELD: no news server delivers articles'
held_none='HELD: no news server configured'
held_disk='HELD: not enough free disk space'
shm=/dev/shm/fusenet-verify-$$
trap 'rm -rf "$shm"' EXIT
trap 'rm -rf "$shm"; exit 1' INT TERM

reload() { curl -s -m 20 -X POST -H "X-Api-Key: $key" -o /dev/null -w '%{http_code}' "$WEB_URL/native/v1/reload"; }
status_json() { curl -s -m 20 -H "X-Api-Key: $key" "$WEB_URL/native/v1/status"; }
history_count() { sab 'mode=history&limit=0' | jq '.history.slots | length'; }
add() { # NAME [NZB]: adds the post as NAME under tv and prints the id
  curl -s -m 20 -H "X-Api-Key: $key" -F "name=@${2:-$RUN/post.nzb};filename=$1.nzb;type=application/x-nzb" \
    "$WEB_URL/api?mode=addfile&cat=tv&output=json" | jq -r '.nzo_ids[0] // empty'
}
labels_of() { slot_of "$1" | jq -c '.labels'; }
status_of() { slot_of "$1" | jq -r '.status'; }
is_held() { [ "$(status_of "$1")" = Queued ] && slot_of "$1" | jq -e --arg label "$2" '.labels | index($label)' > /dev/null; }
no_label() { [ "$(slot_of "$1" | jq '(.labels // []) | length')" = 0 ]; }
completed_ok() { state_is "$1" history:Completed && tree_equals_expected "$WEB_COMPLETE/tv/$2"; }

# restart_on_edit EDIT: stops the server, makes the edit to its file with the command EDIT, and starts it again.
restart_on_edit() {
  stop_web
  "$1"
  start_web "${tuning[@]}"
  wait_web_ready
  web_pid=$(cat "$RUN/web.pid")
}
# reload_on_edit EDIT: makes the edit and asks the running server to read the file again.
reload_on_edit() {
  "$1"
  expect "the reload is accepted (200)" test "$(reload)" = 200
}

# hold_round TAG WHY WARNING EVERY BREAK FIX: breaks the news server's configuration with the edit BREAK
# (applied by a restart), adds two jobs, checks the first is held for WHY (and the second too when EVERY is
# 1: with an engine, only the job that met the outage is labelled, and the one behind it waits), checks that
# a warning matching WARNING (when it is not empty) is in fullstatus, puts the file right with FIX, and
# checks both complete under their ids.
hold_round() {
  local tag=$1 why=$2 warning=$3 every=$4 breakit=$5 fixit=$6 d first second before_rows before_bodies fixed_pid
  d=$RUN/evidence/serve-hold-$tag
  mkdir -p "$d"
  before_rows=$(history_count)
  restart_on_edit "$breakit"
  expect "$tag: the server starts on the broken file" curl -fs -m 5 "$WEB_URL/ping"
  first=$(add "Held.$tag.One")
  second=$(add "Held.$tag.Two")
  expect "$tag: both adds answered an id" test -n "$first" -a -n "$second" -a "$first" != "$second"
  expect "$tag: the first job is Queued with the label '$why'" wait_until 60 is_held "$first" "$why"
  if [ "$every" = 1 ]; then
    expect "$tag: the second job is too" wait_until 60 is_held "$second" "$why"
  else
    expect "$tag: the second job waits behind it, Queued" wait_until 60 state_is "$second" queue:Queued
  fi
  stats_fresh
  before_bodies=$(counter bodies)
  sleep 3
  stats_fresh
  slot_of "$first" | jq . > "$d/first-held.json"
  slot_of "$second" | jq . > "$d/second-held.json"
  sab mode=queue | jq . > "$d/queue-held.json"
  sab 'mode=fullstatus&skip_dashboard=1' | jq . > "$d/fullstatus-held.json"
  expect "$tag: the first job's labels are exactly ['$why']" test "$(labels_of "$first")" = "[\"$why\"]"
  expect "$tag: the status of each is Queued, not Paused, and they are still in the queue" \
    test "$(status_of "$first") $(status_of "$second") $(job_state "$first") $(job_state "$second")" = "Queued Queued queue:Queued queue:Queued"
  expect "$tag: the queue header is not paused: a held queue is not the user's pause" \
    test "$(jq -c '.queue.paused' "$d/queue-held.json")" = false
  expect "$tag: history holds the rows it held before, no failed row" test "$(history_count)" = "$before_rows"
  expect "$tag: the server was asked for no article meanwhile" test "$(counter bodies)" = "$before_bodies"
  if [ "$tag" = refused-login ]; then
    expect "$tag: once the refused login is known, nothing connects to the server for 3 s" \
      stats_quiet 3 "$RUN/stats" connections_opened
  fi
  if [ -n "$warning" ]; then
    expect "$tag: fullstatus has a warning that says why: '$warning'" \
      test "$(jq --arg w "$warning" '[.status.warnings[]? | select(.text | test($w))] | length' "$d/fullstatus-held.json")" -ge 1
  fi
  fixed_pid=$web_pid
  "$fixit" "$tag"
  expect "$tag: the first job completes, byte for byte, under the id it was given" \
    wait_until 90 completed_ok "$first" "Held.$tag.One"
  expect "$tag: the second job too" wait_until 90 completed_ok "$second" "Held.$tag.Two"
  slot_of "$first" | jq . > "$d/first-done.json"
  slot_of "$second" | jq . > "$d/second-done.json"
  expect "$tag: the ids are the ones the adds answered, one history row each" \
    test "$(jq -r .nzo_id "$d/first-done.json") $(jq -r .nzo_id "$d/second-done.json") $(history_rows "$first") $(history_rows "$second")" = "$first $second 1 1"
  expect "$tag: no label is left on them" test "$(jq '[(.labels // []) | length] | add' "$d/first-done.json" "$d/second-done.json" | tr '\n' ' ')" = '0 0 '
  expect "$tag: the queue is empty and no work directory is left" \
    test "$(sab mode=queue | jq '.queue.slots | length')" = 0 -a -z "$(ls -A "$WEB_WORK")"
  [ "$fixit" = fix_by_reload ] && expect "$tag: the repair needed no restart: the process is the one that held the jobs ($fixed_pid)" \
    test "$(cat "$RUN/web.pid")" = "$fixed_pid" -a -d "/proc/$fixed_pid"
}

# The three breaks, and the repair of the news server's section of the file.
edit() { sed "$1" "$config" > "$config.new" && cat "$config.new" > "$config" && rm -f "$config.new"; }
spoil_password() { edit 's/^password = "verify-pw"$/password = "not-the-password"/'; }
spoil_port() { dead=$(free_port); edit "s/^port = $PORT\$/port = $dead/"; }
put_right() { cat "$RUN/config-before-serve-hold.toml" > "$config"; }
drop_servers() { awk '/^\[\[server\]\]/ { skip = 1; next } /^\[/ { skip = 0 } !skip' "$RUN/config-before-serve-hold.toml" > "$config.new" && cat "$config.new" > "$config" && rm -f "$config.new"; }
fix_by_restart() { restart_on_edit put_right; }
fix_by_reload() { reload_on_edit put_right; }

expect "the server starts with its news server" test "$(status_json | jq -c '[.engine.running, .engine.servers]')" = '[true,["127.0.0.1"]]'
hold_round refused-login "$held_servers" 'is held until one does' 0 spoil_password fix_by_reload
hold_round dead-port "$held_servers" 'cannot be reached. Nothing answers at ' 0 spoil_port fix_by_restart
hold_round no-server "$held_none" '' 1 drop_servers fix_by_reload

# --- (d) a disk too small for a job
d=$RUN/evidence/serve-hold-disk
mkdir -p "$d"
lock=/dev/shm/fusenet-disk-filler.lock
if [ -d /dev/shm ] && [ -w /dev/shm ] && command -v fallocate > /dev/null && command -v flock > /dev/null && mkdir -p "$shm"; then
  free_bytes() { echo $(( $(stat -f -c '%a' "$shm") * $(stat -f -c '%S' "$shm") )); }
  mkdir -p "$shm/work" "$shm/complete"
  on_tmpfs() { edit "s|^work_dir = .*|work_dir = \"$shm/work\"|; s|^complete_dir = .*|complete_dir = \"$shm/complete\"|"; }
  restart_on_edit on_tmpfs
  expect "disk: the server starts with its folders on the tmpfs $shm" curl -fs -m 5 "$WEB_URL/ping"
  # Free space belongs to the whole of /dev/shm, so one filler at a time takes it (the lock is the
  # one crates/fusenet-testserver's DiskFiller takes), and what the job lists is read after the
  # filling: the free space with the filler, plus half of the filler. Whatever the other tests do
  # with up to half of it, meanwhile, in either direction, changes neither verdict. The lock is
  # given up before the server restarts, so that the server does not inherit it.
  exec 9> "$lock"
  expect "disk: no other test is filling /dev/shm (the lock on its free space is ours)" flock -w 900 9
  free_before=$(free_bytes)
  filled=$(( free_before / 4 < 768 * 1024 * 1024 ? free_before / 4 : 768 * 1024 * 1024 ))
  fallocate -l "$filled" "$shm/filler.bin"
  claim=$(( $(free_bytes) + filled / 2 ))
  echo "free before the filler: $free_before; the filler: $filled; free with it: $(free_bytes); the job lists: $claim" | tee "$d/numbers.txt"
  {
    echo '<?xml version="1.0" encoding="UTF-8"?>'
    echo '<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">'
    echo ' <file poster="p@verify" date="1700000000" subject="&quot;big.bin&quot; yEnc (1/1)">'
    echo '  <groups><group>alt.binaries.fusenet.test</group></groups>'
    echo '  <segments>'
    awk -v total="$claim" 'BEGIN { n = 1; while (total > 0) { size = total < 8000000 ? total : 8000000; printf "   <segment bytes=\"%d\" number=\"%d\">%d@nowhere.test</segment>\n", size, n, n; total -= size; n++ } }'
    echo '  </segments>'
    echo ' </file>'
    echo '</nzb>'
  } > "$RUN/big.nzb"
  stats_fresh
  asked_before=$(grep -c 'nowhere.test' "$RUN/stats")
  big=$(add Too.Big "$RUN/big.nzb")
  small=$(add Small.One)
  expect "disk: both adds answered an id" test -n "$big" -a -n "$small"
  expect "disk: the big job is Queued with the label '$held_disk'" wait_until 60 is_held "$big" "$held_disk"
  expect "disk: the small job completes while the big one is held" wait_until 90 state_is "$small" history:Completed
  expect "disk: the small job's folder is the post, byte for byte" tree_equals_expected "$shm/complete/tv/Small.One"
  slot_of "$big" | jq . > "$d/big-held.json"
  stats_fresh
  expect "disk: the big job is still held, labelled so, in the queue, and no BODY was asked for it" \
    test "$(jq -c '[.status, .labels]' "$d/big-held.json")" = "[\"Queued\",[\"$held_disk\"]]" \
    -a "$(grep -c 'nowhere.test' "$RUN/stats")" = "$asked_before"
  rm -f "$shm/filler.bin"
  expect "disk: with the filler gone the big job loses its label: it is submitted" wait_until 90 no_label "$big"
  exec 9>&-
  slot_of "$big" | jq . > "$d/big-released.json"
  expect "disk: it is the same job, under the same id" test "$(jq -r .nzo_id "$d/big-released.json")" = "$big"
  # Its articles do not exist: it ends Failed, and a history delete takes its files.
  expect "disk: it then fails, for no server has its articles" wait_until 120 state_is "$big" history:Failed
  sab "mode=history&name=delete&value=$big&del_files=1&archive=0" > /dev/null
  expect "disk: the failed job is deleted with its files" test "$(history_rows "$big")" = 0 -a -z "$(ls -A "$shm/work")"
  restart_on_edit put_right
  rm -rf "$shm"
else
  echo "SKIP  disk: /dev/shm is missing or not writable, or there is no fallocate or flock, so there is no small disk to fill" | tee -a "$RESULT"
fi
finish
