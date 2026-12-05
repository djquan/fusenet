#!/usr/bin/env bash
# Journey: the Tier 2 modes of the SABnzbd API that a dashboard and an app use, through the real
# binary with the full key (feature: serve-tier2, plan M9). One server, one news server, the post of
# three files, and these in order:
#   - translate, get_scripts and warnings: a request with a wrong key is a 403 and a warning that
#     warnings lists (origin auth, the address), warnings&name=clear empties it;
#   - server_stats after a job completed: the news server's own count of articles, today, tried and
#     succeeded, and the bytes it sent, as one number for total, month, week and day;
#   - get_files of a job that waits under a paused queue: the post's three files, their sizes from the
#     NZB, ids that are the same on every read; nothing for a completed job and an unknown id;
#   - queue&name=rename and change_cat of that job: the queue shows the new name and category, the
#     news server is asked for nothing, and the job then completes in the new category's folder;
#   - set_config and del_config of a category: created, used by the next add, pp changed (one line of
#     the file changes), deleted (the file is what it was, byte for byte); and of the misc keywords
#     of the allowlist (no_dupes, history_retention*, download_free, bandwidth_max, default_pp);
#   - a keyword outside the allowlist is `not allowed` and the file stays byte for byte, an invalid
#     value is `invalid value`, and the NZB key is a 403;
#   - retry of a job that failed because its category's folder could not be made: after the folder is
#     put right the job completes under a new id, with the news server asked for no article again;
#   - addlocalfile: refused with the NZB key, refused with no local_roots, taken with the full key from
#     under a root, and refused, with one answer that says nothing of why, for a symlink that leaves
#     the root, a path outside it and a path with `..`;
#   - /metrics with the full key (three ways of sending it) and 401 with no body for every other.
# Needs:
#   scripts/launch.sh --serve --serve-news
# (the default post: a.bin, b.bin and c.bin, in articles of 100000 bytes). Writes evidence/serve-tier2/
# in the run directory: each answer, the config file before and after each change, the metrics text.
#
# usage: scripts/serve-tier2.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-tier2

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-tier2.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }
expect "this run serves the three files of the post (a.bin, b.bin, c.bin) in articles of 100000 bytes" \
  test "$(ls "$RUN/payload" | tr '\n' ' ')" = 'a.bin b.bin c.bin ' -a "$PART_SIZE" = 100000

d=$RUN/evidence/serve-tier2
config=$WEB_DIR/config.toml
mkdir -p "$d"
# A read-only folder is made below; whatever happens, cleanup must be able to delete it.
trap 'chmod -R u+rwx "$WEB_COMPLETE/ro" 2> /dev/null' EXIT

answer_is() { [ "$(jq -c . <<< "$1")" = "$2" ]; }
add() { # NAME CATEGORY: adds the post as NAME under CATEGORY and prints the id
  curl -s -m 20 -H "X-Api-Key: $(web_key)" -F "name=@$RUN/post.nzb;filename=$1.nzb;type=application/x-nzb" \
    "$WEB_URL/api?mode=addfile&cat=$2&output=json" | jq -r '.nzo_ids[0] // empty'
}
completed() { wait_until 60 state_is "$1" history:Completed; }
listed() { # how many jobs the queue and history list in all
  { sab mode=queue; sab 'mode=history&limit=0'; } | jq -s '[.[0].queue.slots[], .[1].history.slots[]] | length'
}
with_key() { # NAME KEY QUERY: the HTTP status of /api?QUERY with KEY as apikey=, its body in $d/NAME.body
  curl -s -m 20 -o "$d/$1.body" -w '%{http_code}' "$WEB_URL/api?$3&apikey=$2&output=json"
}
refused() { # NAME: with_key answered 403, API Key Incorrect
  [ "$(cat "$d/$1.status")" = 403 ] && [ "$(cat "$d/$1.body")" = 'API Key Incorrect' ]
}
snapshot() { cp "$config" "$d/$1.toml"; } # the config file now, as evidence and as a thing to compare with
same_file() { cmp -s "$d/$1.toml" "$config"; }
in_file() { grep -qxF "$1" "$config"; }
changed_lines() { diff "$d/$1.toml" "$config" | grep '^[<>]' | tr '\n' '|'; }
misc() { sab "mode=set_config&section=misc&keyword=$1&value=$2"; }
misc_says() { sab mode=get_config | jq -r ".config.misc.$1"; }
# nzb_bytes NAME: the sum of the sizes of the segments of the file called NAME in the post.
nzb_bytes() {
  awk -v name="&quot;$1&quot;" '/<file / { in_file = index($0, name) > 0 }
    in_file && /<segment / { match($0, /bytes="[0-9]+"/); sum += substr($0, RSTART + 7, RLENGTH - 8) }
    END { printf "%d\n", sum }' "$RUN/post.nzb"
}

# --- t2-translate, t2-scripts: the two reads that answer from nothing
answer=$(sab mode=translate -G --data-urlencode 'value=Grüße, wörld & co = 100%' | tee "$d/translate.json")
expect "t2-translate: translate gives its value back in {\"value\":...}, accents, & and % as they came" \
  test "$(jq -r .value <<< "$answer")" = 'Grüße, wörld & co = 100%'
expect "t2-translate: with no value it is {\"value\":\"\"}" answer_is "$(sab mode=translate)" '{"value":""}'
answer=$(sab mode=get_scripts | tee "$d/get-scripts.json")
expect "t2-scripts: with no scripts_dir, get_scripts is the empty list 4.5.4 gives" answer_is "$answer" '{"scripts":[]}'

# --- t2-warnings: a refused key is written down, listed, and cleared
answer=$(sab mode=warnings | tee "$d/warnings-before.json")
expect "t2-warnings: a server that has refused nothing lists no warning" answer_is "$answer" '{"warnings":[]}'
code=$(curl -s -m 20 -o "$d/wrong-key.body" -w '%{http_code}' "$WEB_URL/api?mode=queue&apikey=not-the-key&output=json")
expect "t2-warnings: a request with a wrong key is a 403, API Key Incorrect" \
  test "$code" = 403 -a "$(cat "$d/wrong-key.body")" = 'API Key Incorrect'
one_warning() { [ "$(sab mode=warnings | jq '.warnings | length')" = 1 ]; }
expect "t2-warnings: warnings lists it" wait_until 10 one_warning
sab mode=warnings | jq . > "$d/warnings-refused.json"
expect "t2-warnings: it is a WARNING of origin auth that names the address, with the keys type, text, time, origin" \
  test "$(jq -c '.warnings[0] | [.type, .origin, .text, (.|keys_unsorted)]' "$d/warnings-refused.json")" \
    = '["WARNING","auth","a SABnzbd API request with a wrong key was refused from 127.0.0.1",["type","text","time","origin"]]'
expect "t2-warnings: its time is now, in seconds since 1970" \
  test "$(( $(date +%s) - $(jq '.warnings[0].time' "$d/warnings-refused.json") ))" -lt 120
expect "t2-warnings: the wrong key itself is nowhere in the answer" test "$(grep -c not-the-key "$d/warnings-refused.json")" = 0
answer=$(sab 'mode=warnings&name=clear' | tee "$d/warnings-clear.json")
expect "t2-warnings: name=clear answers {\"status\":true}" answer_is "$answer" '{"status":true}'
answer=$(sab mode=warnings | tee "$d/warnings-after.json")
expect "t2-warnings: and the list is empty again" answer_is "$answer" '{"warnings":[]}'

# --- t2-stats: server_stats after a job completed is the news server's own count
read_job=$(add Tier.Two.Reads tv)
expect "addfile answers one id" test -n "$read_job"
expect "the job completes" completed "$read_job"
expect "its folder holds the post's three files, byte for byte" tree_equals_expected "$WEB_COMPLETE/tv/Tier.Two.Reads"
stats_fresh
asked=$(counter bodies)
post_articles=$(( $(articles_of a.bin) + $(articles_of b.bin) + $(articles_of c.bin) ))
expect "t2-stats: the news server was asked for each of the post's $post_articles articles once ($asked)" test "$asked" = "$post_articles"
today=$(date -u +%Y-%m-%d)
stats_say() { # ARTICLES: server_stats counts ARTICLES for today, tried and succeeded, and bytes sent
  sab mode=server_stats | jq -e --arg day "$today" --argjson n "$1" \
    '.servers["127.0.0.1"] | .articles_tried[$day] == $n and .articles_success[$day] == $n and .total > 0' > /dev/null
}
expect "t2-stats: server_stats says $asked articles tried and succeeded for 127.0.0.1 today ($today UTC)" wait_until 10 stats_say "$asked"
sab mode=server_stats | jq . > "$d/server-stats.json"
sent=$(jq '.servers["127.0.0.1"].total' "$d/server-stats.json")
expect "t2-stats: it lists the one server, 127.0.0.1" test "$(jq -c '.servers | keys' "$d/server-stats.json")" = '["127.0.0.1"]'
expect "t2-stats: its total, month, week and day are the one number it sent ($sent), and the daily sum is that number too" \
  test "$(jq -c '[.servers["127.0.0.1"] | .total, .month, .week, .day, .daily[$day]] | unique' --arg day "$today" "$d/server-stats.json")" = "[$sent]"
expect "t2-stats: the sums over every server are that number" \
  test "$(jq -c '[.total, .month, .week, .day] | unique' "$d/server-stats.json")" = "[$sent]" -a "$sent" -gt 0

# --- t2-files, t2-edit: a job that waits under a paused queue
expect "queue pause answers {\"status\":true}" answer_is "$(sab mode=pause)" '{"status":true}'
job=$(add Tier.Two.Waiting tv)
expect "a job added under the pause gets an id" test -n "$job"
queue_is() { [ "$(slot_of "$1" | jq -r .status)" = "$2" ]; }
expect "it is Queued" wait_until 10 queue_is "$job" Queued
sab "mode=get_files&value=$job" | tee "$d/get-files.json" | jq . > "$d/get-files.pretty.json"
expected_files=$(for name in a.bin b.bin c.bin; do
  awk -v name="$name" -v bytes="$(nzb_bytes "$name")" 'BEGIN { printf "%s %d.00 %.2f %.2f active\n", name, bytes, bytes / 1048576, bytes / 1048576 }'
done)
expect "t2-files: get_files lists a.bin, b.bin and c.bin with the size of their segments in the NZB, the bytes and the MiB, none done, all active" \
  test "$(jq -r '.files[] | "\(.filename) \(.bytes) \(.mb) \(.mbleft) \(.status)"' "$d/get-files.json")" = "$expected_files"
expect "t2-files: each file has the keys filename, mbleft, mb, bytes, age, nzf_id and status, in that order" \
  test "$(jq -c '[.files[] | keys_unsorted] | unique' "$d/get-files.json")" = '[["filename","mbleft","mb","bytes","age","nzf_id","status"]]'
expect "t2-files: each id is SABnzbd_nzf_ and eight of a-z0-9, and the three differ" \
  test "$(jq -r '.files[].nzf_id' "$d/get-files.json" | grep -cE '^SABnzbd_nzf_[a-z0-9]{8}$')" = 3 \
    -a "$(jq -r '.files[].nzf_id' "$d/get-files.json" | sort -u | wc -l | tr -d ' ')" = 3
expect "t2-files: each age is a number of days" test "$(jq -r '.files[].age' "$d/get-files.json" | grep -cE '^[0-9]+d$')" = 3
expect "t2-files: a second read gives the same ids" \
  test "$(sab "mode=get_files&value=$job" | jq -c '[.files[].nzf_id]')" = "$(jq -c '[.files[].nzf_id]' "$d/get-files.json")"
expect "t2-files: a job that completed has no files" answer_is "$(sab "mode=get_files&value=$read_job")" '{"files":[]}'
expect "t2-files: nor has an id that is no job" answer_is "$(sab 'mode=get_files&value=SABnzbd_nzo_nonesuch')" '{"files":[]}'
expect "t2-files: no value is {\"status\":false,\"error\":\"expects one parameter\"}" \
  answer_is "$(sab mode=get_files)" '{"status":false,"error":"expects one parameter"}'

stats_fresh
before_edit=$(counter bodies)
answer=$(sab "mode=queue&name=rename&value=$job&value2=Tier.Two.Renamed" | tee "$d/rename.json")
expect "t2-edit: queue rename answers {\"status\":true}" answer_is "$answer" '{"status":true}'
answer=$(sab "mode=change_cat&value=$job&value2=movies" | tee "$d/change-cat.json")
expect "t2-edit: change_cat answers {\"status\":true}" answer_is "$answer" '{"status":true}'
sab mode=queue | jq . > "$d/queue-edited.json"
expect "t2-edit: the queue lists the job as Tier.Two.Renamed in movies, still Queued" \
  test "$(slot_of "$job" | jq -c '[.filename, .cat, .status]')" = '["Tier.Two.Renamed","movies","Queued"]'
stats_fresh
expect "t2-edit: the queue is paused, and the news server was asked for nothing while the job was changed" \
  test "$(sab mode=queue | jq -r .queue.paused)" = true -a "$(counter bodies)" = "$before_edit"
expect "t2-edit: rename of an id that is no job is {\"status\":false}" \
  answer_is "$(sab 'mode=queue&name=rename&value=SABnzbd_nzo_nonesuch&value2=Nothing')" '{"status":false}'
expect "t2-edit: change_cat of an id that is no job is {\"status\":false}" \
  answer_is "$(sab 'mode=change_cat&value=SABnzbd_nzo_nonesuch&value2=movies')" '{"status":false}'
expect "queue resume answers {\"status\":true}" answer_is "$(sab mode=resume)" '{"status":true}'
expect "t2-edit: the job completes" completed "$job"
slot_of "$job" > "$d/renamed-slot.json"
expect "t2-edit: history lists it as Tier.Two.Renamed in movies" \
  test "$(jq -c '[.name, .category]' "$d/renamed-slot.json")" = '["Tier.Two.Renamed","movies"]'
expect "t2-edit: it finished in \$WEB_COMPLETE/movies/Tier.Two.Renamed, byte for byte, and no folder has its first name" \
  test "$(jq -r .storage "$d/renamed-slot.json")" = "$WEB_COMPLETE/movies/Tier.Two.Renamed" \
    -a -z "$(find "$WEB_COMPLETE" -name 'Tier.Two.Waiting*')"
expect "t2-edit: and the folder holds the post's files" tree_equals_expected "$WEB_COMPLETE/movies/Tier.Two.Renamed"

# --- t2-category: set_config and del_config of a category, through the writer
snapshot config-0-before
answer=$(sab 'mode=set_config&section=categories&keyword=Journey&dir=journey/out&pp=2&priority=1' | tee "$d/set-config-category.json")
expect "t2-category: set_config makes the category, in lower case, and answers it as get_config shows it" \
  test "$(jq -c '.config.categories | map({name, pp, dir, priority})' <<< "$answer")" = '[{"name":"journey","pp":"2","dir":"journey/out","priority":1}]'
snapshot config-1-created
{ cat "$d/config-0-before.toml"; printf '\n[[category]]\nname = "journey"\ndir = "journey/out"\npp = 2\npriority = "high"\n'; } > "$d/config-1-expected.toml"
expect "t2-category: the file is what it was, with a [[category]] table added after the others and no other change" \
  cmp -s "$d/config-1-expected.toml" "$config"
expect "t2-category: get_cats lists it at once" test "$(sab mode=get_cats | jq -c '.categories | index("journey") != null')" = true
journey_job=$(add Tier.Two.Journey journey)
expect "t2-category: the next add can use it" test -n "$journey_job"
expect "t2-category: the job completes" completed "$journey_job"
expect "t2-category: in \$WEB_COMPLETE/journey/out/Tier.Two.Journey, the category's folder, byte for byte" \
  tree_equals_expected "$WEB_COMPLETE/journey/out/Tier.Two.Journey"
answer=$(sab 'mode=set_config&section=categories&keyword=journey&pp=3' | tee "$d/set-config-pp.json")
expect "t2-category: set_config of pp=3 answers the category with pp \"3\"" test "$(jq -c '.config.categories[0].pp' <<< "$answer")" = '"3"'
expect "t2-category: and one line of the file changed, pp = 2 to pp = 3" test "$(changed_lines config-1-created)" = '< pp = 2|> pp = 3|'
answer=$(sab 'mode=del_config&section=categories&keyword=journey' | tee "$d/del-config-category.json")
expect "t2-category: del_config answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "t2-category: get_cats no longer lists it" test "$(sab mode=get_cats | jq -c '.categories | index("journey") == null')" = true
expect "t2-category: the file is what it was before the category was made, byte for byte" same_file config-0-before
expect "t2-category: a second del_config is {\"status\":true} as in SABnzbd" \
  test "$(sab 'mode=del_config&section=categories&keyword=journey')" = '{"status":true}'
expect "t2-category: and changes nothing" same_file config-0-before
expect "t2-category: the job that was made in it is still in history, Completed in journey" \
  test "$(slot_of "$journey_job" | jq -c '[.status, .category]')" = '["Completed","journey"]'

# --- t2-misc: the misc keywords of the allowlist
answer=$(misc no_dupes 2 | tee "$d/set-config-no-dupes.json")
expect "t2-misc: no_dupes=2 answers {\"config\":{\"misc\":{\"no_dupes\":2}}}" answer_is "$answer" '{"config":{"misc":{"no_dupes":2}}}'
expect "t2-misc: the file says no_dupes = \"pause\"" in_file 'no_dupes = "pause"'
expect "t2-misc: and get_config says 2" test "$(misc_says no_dupes)" = 2
misc no_dupes 0 > /dev/null
expect "t2-misc: no_dupes=0 is no_dupes = \"off\"" in_file 'no_dupes = "off"'
answer=$(misc history_retention 30d | tee "$d/set-config-retention.json")
expect "t2-misc: history_retention=30d answers the keyword as 4.5.4 gives it, empty" answer_is "$answer" '{"config":{"misc":{"history_retention":""}}}'
expect "t2-misc: the file says history_retention = \"days:30\"" in_file 'history_retention = "days:30"'
answer=$(misc history_retention_option number-delete)
expect "t2-misc: history_retention_option=number-delete answers itself" \
  answer_is "$answer" '{"config":{"misc":{"history_retention_option":"number-delete"}}}'
expect "t2-misc: and keeps the count the file had: number:30" in_file 'history_retention = "number:30"'
answer=$(misc history_retention_number 50)
expect "t2-misc: history_retention_number=50 answers 50 as a number" \
  answer_is "$answer" '{"config":{"misc":{"history_retention_number":50}}}'
expect "t2-misc: the file says number:50" in_file 'history_retention = "number:50"'
expect "t2-misc: and get_config says option number-delete and number 50" \
  test "$(misc_says history_retention_option) $(misc_says history_retention_number)" = 'number-delete 50'
misc history_retention_option all > /dev/null
expect "t2-misc: history_retention_option=all is history_retention = \"all\"" in_file 'history_retention = "all"'
answer=$(misc download_free 1G | tee "$d/set-config-download-free.json")
expect "t2-misc: download_free=1G is 1 GiB, as 4.5.4 reads G, in whole bytes in the answer" \
  answer_is "$answer" '{"config":{"misc":{"download_free":"1073741824"}}}'
expect "t2-misc: in the file" in_file 'download_free = "1073741824"'
expect "t2-misc: and in get_config" test "$(misc_says download_free)" = 1073741824
misc download_free '' > /dev/null
expect "t2-misc: an empty download_free takes the key out of the file" test "$(grep -c '^download_free' "$config")" = 0
answer=$(misc bandwidth_max 10M | tee "$d/set-config-bandwidth.json")
expect "t2-misc: bandwidth_max=10M is 10485760 bytes in the answer" \
  answer_is "$answer" '{"config":{"misc":{"bandwidth_max":"10485760"}}}'
expect "t2-misc: in the file" in_file 'bandwidth_max = "10485760"'
expect "t2-misc: and in get_config" test "$(misc_says bandwidth_max)" = 10485760
misc bandwidth_max '' > /dev/null
expect "t2-misc: an empty bandwidth_max takes the key out of the file" test "$(grep -c '^bandwidth_max' "$config")" = 0
answer=$(misc default_pp 2 | tee "$d/set-config-default-pp.json")
expect "t2-misc: default_pp=2 answers 2 as a number" answer_is "$answer" '{"config":{"misc":{"default_pp":2}}}'
expect "t2-misc: the file says default_pp = 2" in_file 'default_pp = 2'
misc default_pp 3 > /dev/null
expect "t2-misc: default_pp=3 puts it back" test "$(misc_says default_pp)" = 3
expect "t2-misc: and the file says so" in_file 'default_pp = 3'

# --- t2-refused: nothing outside the allowlist is written
snapshot config-2-before-refusals
sab mode=get_config | jq -S . > "$d/get-config-before-refusals.json"
for query in \
  'section=misc&keyword=complete_dir&value=/tmp/evil' \
  'section=misc&keyword=download_dir&value=/tmp/evil' \
  'section=misc&keyword=local_roots&value=/' \
  'section=misc&keyword=watch_dir&value=/' \
  'section=misc&keyword=api_key&value=abc' \
  'section=misc&keyword=nonesuch&value=1' \
  'section=servers&keyword=Evil&host=evil.example' \
  'section=categories&keyword=tv&script=evil.sh' \
  'section=categories&keyword=tv&order=9'; do
  answer=$(sab "mode=set_config&$query")
  echo "$query -> $answer" >> "$d/refusals.txt"
  expect "t2-refused: set_config $query is {\"status\":false,\"error\":\"not allowed\"}" \
    answer_is "$answer" '{"status":false,"error":"not allowed"}'
done
for query in 'section=categories&keyword=*' 'section=misc&keyword=no_dupes' 'section=servers&keyword=x'; do
  answer=$(sab "mode=del_config&$query")
  echo "del_config $query -> $answer" >> "$d/refusals.txt"
  expect "t2-refused: del_config $query is {\"status\":false,\"error\":\"not allowed\"}" \
    answer_is "$answer" '{"status":false,"error":"not allowed"}'
done
expect "t2-refused: set_config of default_pp=9 is {\"status\":false,\"error\":\"invalid value\"}" \
  answer_is "$(misc default_pp 9)" '{"status":false,"error":"invalid value"}'
expect "t2-refused: set_config of a category's dir=../out is invalid value" \
  answer_is "$(sab 'mode=set_config&section=categories&keyword=tv&dir=../out')" '{"status":false,"error":"invalid value"}'
expect "t2-refused: set_config with no keyword is expects one parameter" \
  answer_is "$(sab 'mode=set_config&section=categories')" '{"status":false,"error":"expects one parameter"}'
expect "t2-refused: after every refusal the file is what it was, byte for byte" same_file config-2-before-refusals
expect "t2-refused: and get_config says what it said" \
  test "$(sab mode=get_config | jq -S .)" = "$(cat "$d/get-config-before-refusals.json")"
with_key set-config-nzb-key "$(web_value nzb_key)" 'mode=set_config&section=misc&keyword=no_dupes&value=1' > "$d/set-config-nzb-key.status"
expect "t2-refused: set_config with the NZB key is a 403, API Key Incorrect" refused set-config-nzb-key
with_key del-config-nzb-key "$(web_value nzb_key)" 'mode=del_config&section=categories&keyword=tv' > "$d/del-config-nzb-key.status"
expect "t2-refused: and so is del_config" refused del-config-nzb-key
expect "t2-refused: neither changed the file" same_file config-2-before-refusals

# --- t2-retry: a job that failed on a folder it could not make, retried when the folder is right
if [ "$(id -u)" = 0 ]; then
  echo "SKIP  t2-retry: root can write to a folder with no write bit, so no job fails on it" | tee -a "$RESULT"
else
  ro=$WEB_COMPLETE/ro
  mkdir -p "$ro"
  chmod 555 "$ro"
  answer=$(sab 'mode=set_config&section=categories&keyword=ro&dir=ro/x')
  expect "t2-retry: a category whose folder is under one that is not writable" \
    test "$(jq -c '.config.categories[0] | [.name, .dir]' <<< "$answer")" = '["ro","ro/x"]'
  failing=$(add Tier.Two.Retry ro)
  expect "addfile answers one id" test -n "$failing"
  expect "t2-retry: the job fails when the engine's files are to move" wait_until 60 state_is "$failing" history:Failed
  slot_of "$failing" > "$d/failed-slot.json"
  expect "t2-retry: it says why: i/o error on the folder, Permission denied" \
    sh -c "jq -r .fail_message '$d/failed-slot.json' | grep -qF '$ro/x' && jq -r .fail_message '$d/failed-slot.json' | grep -q 'Permission denied'"
  failed_storage=$(jq -r .storage "$d/failed-slot.json")
  expect "t2-retry: its storage is its work directory, under \$WEB_WORK, and it is there" \
    sh -c "case '$failed_storage' in '$WEB_WORK'/*) test -d '$failed_storage' ;; *) false ;; esac"
  expect "t2-retry: nothing was published" test -z "$(ls -A "$ro")"
  stats_fresh
  fetched=$(counter bodies)
  chmod 755 "$ro"
  answer=$(sab "mode=retry&value=$failing" | tee "$d/retry.json")
  new=$(jq -r '.nzo_id // empty' <<< "$answer")
  expect "t2-retry: retry answers {\"status\":true,\"nzo_id\":...} with an id of its own" \
    test "$(jq -c '.status' <<< "$answer")" = true -a -n "$new" -a "$new" != "$failing"
  expect "t2-retry: the new job completes" completed "$new"
  expect "t2-retry: in \$WEB_COMPLETE/ro/x/Tier.Two.Retry, byte for byte" tree_equals_expected "$ro/x/Tier.Two.Retry"
  expect "t2-retry: it has the name and the category of the job that failed" \
    test "$(slot_of "$new" | jq -c '[.name, .category]')" = '["Tier.Two.Retry","ro"]'
  expect "t2-retry: the old id is in neither list nor the archive" test "$(job_state "$failing")" = none -a "$(history_rows "$failing")" = 0
  stats_fresh
  expect "t2-retry: the news server was asked for no article again ($fetched BODY requests before the retry, $(counter bodies) after)" \
    test "$(counter bodies)" = "$fetched"
  expect "t2-retry: retry of the old id is {\"status\":false,\"error\":\"item does not exist\"}" \
    answer_is "$(sab "mode=retry&value=$failing")" '{"status":false,"error":"item does not exist"}'
  expect "t2-retry: so is retry of a job that completed" \
    answer_is "$(sab "mode=retry&value=$new")" '{"status":false,"error":"item does not exist"}'
  expect "t2-retry: retry_all with nothing failed is {\"status\":[]}" answer_is "$(sab mode=retry_all)" '{"status":[]}'
  sab 'mode=del_config&section=categories&keyword=ro' > /dev/null
fi

# --- t2-local: addlocalfile reads a file from under local_roots, for the full key
mkdir -p "$RUN/local" "$RUN/outside"
cp "$RUN/post.nzb" "$RUN/local/Tier.Two.Local.nzb"
cp "$RUN/post.nzb" "$RUN/outside/Outside.nzb"
ln -s "$RUN/outside/Outside.nzb" "$RUN/local/leaving.nzb"
local_query() { printf 'mode=addlocalfile&cat=tv&name=%s' "$(printf %s "$1" | jq -sRr @uri)"; }
refusal='{"status":false,"error":"file does not exist"}'
have=$(listed)
answer=$(sab "$(local_query "$RUN/local/Tier.Two.Local.nzb")" | tee "$d/addlocalfile-no-roots.json")
expect "t2-local: with no local_roots the full key is refused: $refusal" answer_is "$answer" "$refusal"
with_key addlocalfile-nzb-key "$(web_value nzb_key)" "$(local_query "$RUN/local/Tier.Two.Local.nzb")" > "$d/addlocalfile-nzb-key.status"
expect "t2-local: the NZB key is a 403, API Key Incorrect, though the path is fine" refused addlocalfile-nzb-key
expect "t2-local: no job was added by either" test "$(listed)" = "$have"
downloads_set local_roots "[\"$RUN/local\"]"
expect "t2-local: local_roots = [\"\$RUN/local\"] is in the file" in_file "local_roots = [\"$RUN/local\"]"
expect "t2-local: the reload is accepted (200)" test "$(reload_web)" = 200
with_key addlocalfile-nzb-key-roots "$(web_value nzb_key)" "$(local_query "$RUN/local/Tier.Two.Local.nzb")" > "$d/addlocalfile-nzb-key-roots.status"
expect "t2-local: with a root, the NZB key is still a 403" refused addlocalfile-nzb-key-roots
expect "t2-local: and adds no job" test "$(listed)" = "$have"
answer=$(sab "$(local_query "$RUN/local/Tier.Two.Local.nzb")" | tee "$d/addlocalfile.json")
local_job=$(jq -r '.nzo_ids[0] // empty' <<< "$answer")
expect "t2-local: the full key adds the file under the root: {\"status\":true,\"nzo_ids\":[id]}" \
  test "$(jq -c '.status' <<< "$answer")" = true -a -n "$local_job"
expect "t2-local: the job completes, named for the file" completed "$local_job"
expect "t2-local: its name is Tier.Two.Local, the file's" test "$(slot_of "$local_job" | jq -r .name)" = Tier.Two.Local
expect "t2-local: and \$WEB_COMPLETE/tv/Tier.Two.Local holds the post's files, byte for byte" \
  tree_equals_expected "$WEB_COMPLETE/tv/Tier.Two.Local"
expect "t2-local: the NZB is where it was, with the bytes it had" cmp -s "$RUN/local/Tier.Two.Local.nzb" "$RUN/post.nzb"
have=$(listed)
refuse() { # NAME PATH: addlocalfile of PATH is the one refusal, whatever the path is
  sab "$(local_query "$2")" > "$d/addlocalfile-$1.json"
  answer_is "$(cat "$d/addlocalfile-$1.json")" "$refusal"
}
expect "t2-local: a symlink under the root that leaves it is refused: $refusal" refuse leaving "$RUN/local/leaving.nzb"
expect "t2-local: a real NZB outside the root is refused the same way" refuse outside "$RUN/outside/Outside.nzb"
expect "t2-local: a path that climbs out of the root with .. is refused the same way" refuse dotdot "$RUN/local/../outside/Outside.nzb"
expect "t2-local: a path that is nothing is refused the same way" refuse missing "$RUN/local/nothing.nzb"
same_bytes_as_no_roots() {
  local name
  for name in leaving outside dotdot missing; do cmp -s "$d/addlocalfile-$name.json" "$d/addlocalfile-no-roots.json" || return 1; done
}
expect "t2-local: all four answers are the same bytes as the answer with no roots" same_bytes_as_no_roots
expect "t2-local: none of them added a job" test "$(listed)" = "$have"
sab mode=warnings > "$d/warnings-after-local.json"
expect "t2-local: no path of a refused request is in the warnings, the log or the server's output" \
  test "$(cat "$d/warnings-after-local.json" "$WEB_DIR/logs/fusenet.log" "$WEB_OUT" "$WEB_ERR" | grep -cE 'Outside\.nzb|leaving\.nzb|nothing\.nzb')" = 0

# --- t2-metrics: /metrics for the full key
stats_fresh
curl -s -m 20 -D "$d/metrics.headers" -o "$d/metrics.txt" -H "X-Api-Key: $(web_key)" "$WEB_URL/metrics"
expect "t2-metrics: the full key in X-Api-Key gets 200, text/plain; version=0.0.4; charset=utf-8, no-store" \
  sh -c "head -1 '$d/metrics.headers' | grep -q ' 200' && grep -qi '^content-type: text/plain; version=0.0.4; charset=utf-8' '$d/metrics.headers' && grep -qi '^cache-control: no-store' '$d/metrics.headers'"
metric() { awk -v series="$1" '/^#/ { next } index($0, series " ") == 1 { print $2; exit }' "$d/metrics.txt"; }
completed_rows=$(sab 'mode=history&limit=0' | jq '[.history.slots[] | select(.status == "Completed")] | length')
expect "t2-metrics: fusenet_history_jobs counts the $completed_rows completed jobs and no failed one" \
  test "$(metric 'fusenet_history_jobs{outcome="completed"}') $(metric 'fusenet_history_jobs{outcome="failed"}')" = "$completed_rows 0"
expect "t2-metrics: the queue is empty: each of the six stages is a series at 0" \
  test "$(for state in grabbing queued held downloading post-processing paused; do metric "fusenet_queue_jobs{state=\"$state\"}"; done | grep -cx 0)" = 6
expect "t2-metrics: and it is not paused" test "$(metric fusenet_queue_paused)" = 0
asked=$(counter bodies)
expect "t2-metrics: the articles the server was asked for and the ones that came are the news server's own count ($asked)" \
  test "$(metric 'fusenet_server_articles_total{server="127.0.0.1",result="requested"}') $(metric 'fusenet_server_articles_total{server="127.0.0.1",result="received"}')" = "$asked $asked"
sab mode=server_stats | jq . > "$d/server-stats-final.json"
expect "t2-metrics: fusenet_server_bytes_total is the total server_stats gives" \
  test "$(metric 'fusenet_server_bytes_total{server="127.0.0.1"}')" = "$(jq '.servers["127.0.0.1"].total' "$d/server-stats-final.json")"
text_is_whole() {
  [ "$(grep -c '^# TYPE ' "$d/metrics.txt")" = "$(grep -c '^# HELP ' "$d/metrics.txt")" ] \
    && [ "$(tail -c1 "$d/metrics.txt" | od -An -tx1 | tr -d ' \n')" = 0a ]
}
expect "t2-metrics: every metric has its HELP and its TYPE, and the text ends in a newline" text_is_whole
expect "t2-metrics: no key, no job name and no path is in the text" \
  test "$(grep -cE "$(web_key)|$(web_value nzb_key)|$(feed_key)|Tier\.Two|$RUN" "$d/metrics.txt")" = 0
expect "t2-metrics: the full key as a bearer token, as Prometheus sends it, gets 200" \
  test "$(curl -s -m 20 -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $(web_key)" "$WEB_URL/metrics")" = 200
expect "t2-metrics: the full key as ?apikey= gets 200" \
  test "$(curl -s -m 20 -o /dev/null -w '%{http_code}' "$WEB_URL/metrics?apikey=$(web_key)")" = 200
refused_metrics() { # KEY: 401 and no body for /metrics with KEY as apikey= (no key when empty)
  curl -s -m 20 -o "$d/metrics-refused.body" -w '%{http_code}' "$WEB_URL/metrics${1:+?apikey=$1}" > "$d/metrics-refused.status"
  [ "$(cat "$d/metrics-refused.status")" = 401 ] && [ ! -s "$d/metrics-refused.body" ]
}
expect "t2-metrics: no key is 401 with no body" refused_metrics ""
expect "t2-metrics: the NZB key is 401 with no body" refused_metrics "$(web_value nzb_key)"
expect "t2-metrics: the feed key is 401 with no body" refused_metrics "$(feed_key)"
expect "t2-metrics: a wrong key is 401 with no body" refused_metrics "not-the-key"

expect "the queue is empty at the end" test "$(sab mode=queue | jq '.queue.slots | length')" = 0
finish
