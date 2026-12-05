#!/usr/bin/env bash
# Journey: `fusenet serve` watches a folder (`[downloads] watch_dir`, plan M5). An NZB dropped in
# it is added once two polls, 5 s apart, find it unchanged, moved to `watch_dir/added/`, and its job
# downloads from the test news server into `$WEB_COMPLETE/<name>` byte for byte (feature: serve-watch).
# A copy that goes on for nine seconds is not taken while it goes on, a `.nzb.gz` is unzipped, a
# file that is no NZB stays with a warning, and a hidden file, a `.txt` and a `.nzb.part` are left
# alone. Needs:
#   scripts/launch.sh --serve --serve-news
# The journey edits `$WEB_DIR/config.toml` to name the folder and tells the server to read it again,
# as an operator does. Writes evidence/serve-watch-*/ in the run directory.
#
# usage: scripts/serve-watch.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-watch

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-watch.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }
key=$(web_key)
watch=$RUN/web-watch
mkdir -p "$watch"
expect "the server has an engine with the test server in it (launched with --serve-news)" \
  test "$(curl -s -m 20 -H "X-Api-Key: $key" "$WEB_URL/native/v1/status" | jq -c '[.engine.running, .engine.servers]')" = '[true,["127.0.0.1"]]'

# --- name the folder, and have the server read the file again
sed -i "s|^complete_dir = .*|&\nwatch_dir = \"$watch\"|" "$WEB_DIR/config.toml"
expect "the config names the watched folder" grep -qx "watch_dir = \"$watch\"" "$WEB_DIR/config.toml"
reloaded=$(curl -s -m 20 -o "$RUN/evidence/serve-watch-reload.txt" -w '%{http_code}' -X POST -H "X-Api-Key: $key" "$WEB_URL/native/v1/reload")
expect "the server read the file again (POST /native/v1/reload answers 200)" test "$reloaded" = 200

watched_jobs() { db "SELECT count(*) FROM job WHERE source = 'watched'"; }
watched_id() { db "SELECT nzo_id FROM job WHERE source = 'watched' AND name = '$1'"; }
warnings() { sab mode=fullstatus | jq -r '.status.warnings[]?'; }
has_watched() { [ "$(watched_jobs)" = "$1" ]; }
warned_about() { warnings | grep -q "$1"; }

# --- a file dropped in the folder
cp "$RUN/post.nzb" "$watch/Watched.Show.S01E07.nzb"
dropped=$SECONDS
sleep 3.5
expect "after 3.5 s the file is still in the folder and has no job: two polls 5 s apart come first" \
  test "$(watched_jobs) $(ls "$watch")" = '0 Watched.Show.S01E07.nzb'
wait_until 16 has_watched 1
expect "the file is added as a watched job within two more polls" test "$(watched_jobs)" = 1
expect "that took at least the 5 s of a second poll after the drop" test $((SECONDS - dropped)) -ge 4
id=$(watched_id Watched.Show.S01E07)
expect "the job has the name of the file and its source is watched" \
  test "$(db "SELECT name, source, source_name FROM job WHERE nzo_id = '$id'")" = 'Watched.Show.S01E07|watched|Watched.Show.S01E07.nzb'
wait_until 120 state_is "$id" history:Completed
slot_of "$id" | jq . > "$RUN/evidence/serve-watch-first.json"
expect "the job completes in history under no category" \
  test "$(jq -r '[.status, .category, .name] | join(" ")' "$RUN/evidence/serve-watch-first.json")" = 'Completed * Watched.Show.S01E07'
expect "its folder holds exactly the served files, byte for byte" tree_equals_expected "$WEB_COMPLETE/Watched.Show.S01E07"
expect "the file was moved to added/ with its bytes, and nothing else is in the folder" \
  test "$(ls "$watch")" = added -a "$(ls "$watch/added")" = Watched.Show.S01E07.nzb
expect "the moved file is the one dropped" cmp -s "$watch/added/Watched.Show.S01E07.nzb" "$RUN/post.nzb"

# --- a copy that goes on is not taken while it goes on
size=$(wc -c < "$RUN/post.nzb" | tr -d ' ')
piece=$(( (size + 3) / 4 ))
slow_taken=0
for n in 0 1 2 3; do
  dd if="$RUN/post.nzb" bs="$piece" skip="$n" count=1 status=none >> "$watch/Slow.Writer.S01E08.nzb"
  [ "$(watched_jobs)" = 1 ] || slow_taken=1
  sleep 3
done
expect "the half-written copy was never taken: one watched job through nine seconds of writing" test "$slow_taken" = 0
expect "no warning says it was read half written" test -z "$(warnings | grep -c Slow.Writer | grep -v '^0$')"
wait_until 16 has_watched 2
expect "once it is quiet it is added" test "$(watched_jobs)" = 2
slow=$(watched_id Slow.Writer.S01E08)
wait_until 120 state_is "$slow" history:Completed
expect "the slow copy's job completes with the served files" tree_equals_expected "$WEB_COMPLETE/Slow.Writer.S01E08"

# --- a gzip, and what is left alone
gzip -c "$RUN/post.nzb" > "$watch/Zipped.Watch.nzb.gz"
printf 'this is not an NZB\n' > "$watch/Not.An.NZB.nzb"
cp "$RUN/post.nzb" "$watch/notes.txt"
cp "$RUN/post.nzb" "$watch/.hidden.nzb"
cp "$RUN/post.nzb" "$watch/copy.nzb.part"
wait_until 16 has_watched 3
zipped=$(watched_id Zipped.Watch)
expect "a .nzb.gz is added, and the job loses both extensions" test -n "$zipped"
wait_until 120 state_is "$zipped" history:Completed
expect "the zipped job completes with the served files" tree_equals_expected "$WEB_COMPLETE/Zipped.Watch"
wait_until 16 warned_about Not.An.NZB
warnings > "$RUN/evidence/serve-watch-warnings.txt"
expect "a file that is no NZB has one warning that names it" \
  test "$(grep -c Not.An.NZB "$RUN/evidence/serve-watch-warnings.txt")" = 1
expect "it stays in the folder, with the files that are not candidates, and the gzip went to added/" \
  test "$(ls -A "$watch" | tr '\n' ' ')" = '.hidden.nzb Not.An.NZB.nzb added copy.nzb.part notes.txt '
expect "added/ holds the three NZBs taken, none overwritten" \
  test "$(ls "$watch/added" | tr '\n' ' ')" = 'Slow.Writer.S01E08.nzb Watched.Show.S01E07.nzb Zipped.Watch.nzb.gz '
expect "three jobs, one each, and none for what is left alone" test "$(db "SELECT count(*) FROM job")" = 3
expect "the queue is empty" test "$(sab mode=queue | jq '.queue.noofslots_total')" = 0
finish
