#!/usr/bin/env bash
# Journey: `fusenet serve` takes an NZB the ways SABnzbd's clients send one, downloads it from the
# test news server and leaves the files, byte for byte, in the category's folder (feature:
# serve-add). Six jobs: `addfile` as the multipart part `name` (Sonarr, Radarr), as `nzbfile`, a
# gzipped upload, and `addurl` three ways against a link server that this journey starts on
# 127.0.0.1 (Prowlarr: everything in the query and an empty POST body with no Content-Type; Mylar: a
# urlencoded form body; a plain GET). A text file and a bad gzip are no NZB, and answer
# {"status":false,"nzo_ids":[]} with nothing left behind. Needs:
#   scripts/launch.sh --serve --serve-news
# Everything is sent with the full key, which links on 127.0.0.1 need. Writes evidence/serve-add-*/
# in the run directory, and the link server's log as links.err.
#
# usage: scripts/serve-add.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-add

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-add.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }

key=$(web_key)
status_json() { curl -s -m 20 -H "X-Api-Key: $key" "$WEB_URL/native/v1/status"; }
expect "the server has an engine with the test server in it (launched with --serve-news)" \
  test "$(status_json | jq -c '[.engine.running, .engine.servers]')" = '[true,["127.0.0.1"]]'

# call LABEL curl-args...: one request, recorded under evidence/serve-add-LABEL/ with its headers.
call() {
  local label=$1
  shift
  "$here/capture.sh" "serve-add-$label" -- curl -si -m 30 "$@" > /dev/null
}
body_of() { sed '1,/^\r\{0,1\}$/d' "$RUN/evidence/serve-add-$1/stdout.txt"; }
id_of() { body_of "$1" | jq -r '.nzo_ids[0] // empty'; }
answers_one_id() { [ "$(body_of "$1" | jq -c '.status, (.nzo_ids | length)' | tr '\n' ' ')" = 'true 1 ' ] \
  && body_of "$1" | jq -e '.nzo_ids[0] | test("^SABnzbd_nzo_[0-9a-z]{8}$")'; }
queue_total() { sab mode=queue | jq '.queue.noofslots_total'; }
history_total() { { sab 'mode=history&limit=0'; sab 'mode=history&limit=0&archive=1'; } | jq -s '[.[].history.slots | length] | add'; }
nzb_files() { find "$WEB_DIR/nzb" -type f | wc -l | tr -d ' '; }

# --- the link server: a directory of NZBs on a loopback port, python3 and nothing else
mkdir -p "$RUN/links"
for link in Prowlarr.S01E04 Mylar.S01E05 Plain.S01E06; do cp "$RUN/post.nzb" "$RUN/links/$link.nzb"; done
links_port=$(free_port)
python3 -I -m http.server --bind 127.0.0.1 "$links_port" --directory "$RUN/links" \
  > "$RUN/links.out" 2> "$RUN/links.err" < /dev/null &
links_pid=$!
disown
echo "$links_pid" > "$RUN/links.pid"
trap 'kill "$links_pid" 2> /dev/null' EXIT
wait_until 20 curl -fs -m 2 -o /dev/null "http://127.0.0.1:$links_port/Plain.S01E06.nzb"
expect "the link server answers on 127.0.0.1:$links_port" curl -fs -m 2 -o /dev/null "http://127.0.0.1:$links_port/Plain.S01E06.nzb"
: > "$RUN/links.err"
link() { echo "http://127.0.0.1:$links_port/$1.nzb"; }
# links_asked N: the link server has logged N requests. It logs one after it has answered it.
links_asked() { [ "$(grep -c '"GET ' "$RUN/links.err")" = "$1" ]; }

# --- uploads
gzip -c "$RUN/post.nzb" > "$RUN/Gzipped.nzb.gz"
call upload-name -H "X-Api-Key: $key" \
  -F "name=@$RUN/post.nzb;filename=Some.Show.S01E01.nzb;type=application/x-nzb" \
  "$WEB_URL/api?mode=addfile&cat=tv&priority=-100&output=json"
call upload-nzbfile -H "X-Api-Key: $key" \
  -F "nzbfile=@$RUN/post.nzb;filename=Other.Movie.2024.nzb;type=application/x-nzb" \
  "$WEB_URL/api?mode=addfile&cat=movies&output=json"
call upload-gz -H "X-Api-Key: $key" \
  -F "name=@$RUN/Gzipped.nzb.gz;filename=Gzipped.Show.S01E03.nzb.gz;type=application/x-gzip" \
  "$WEB_URL/api?mode=addfile&cat=tv&output=json"
expect "addfile with the part name: {\"status\":true,\"nzo_ids\":[one id]}" answers_one_id upload-name
expect "addfile with the part nzbfile: the same answer" answers_one_id upload-nzbfile
expect "addfile with a .nzb.gz: the same answer" answers_one_id upload-gz

# --- links, three ways
link_prowlarr=$(link Prowlarr.S01E04)
link_mylar=$(link Mylar.S01E05)
link_plain=$(link Plain.S01E06)
call url-prowlarr -X POST -H 'Content-Type:' -H 'Content-Length: 0' \
  "$WEB_URL/api?mode=addurl&name=$(printf %s "$link_prowlarr" | jq -sRr @uri)&cat=tv&priority=-100&apikey=$key&output=json"
call url-mylar -X POST \
  --data-urlencode mode=addurl --data-urlencode "name=$link_mylar" --data-urlencode cat=tv \
  --data-urlencode "apikey=$key" --data-urlencode output=json "$WEB_URL/api"
call url-get -G \
  --data-urlencode mode=addurl --data-urlencode "name=$link_plain" --data-urlencode cat=tv \
  --data-urlencode "apikey=$key" --data-urlencode output=json "$WEB_URL/api"
expect "addurl, everything in the query and an empty POST body with no Content-Type (Prowlarr): one id" answers_one_id url-prowlarr
expect "addurl, a urlencoded form body (Mylar): one id" answers_one_id url-mylar
expect "addurl, a plain GET: one id" answers_one_id url-get

# --- every job completes, one after another
names=(Some.Show.S01E01 Other.Movie.2024 Gzipped.Show.S01E03 Prowlarr.S01E04 Mylar.S01E05 Plain.S01E06)
cats=(tv movies tv tv tv tv)
labels=(upload-name upload-nzbfile upload-gz url-prowlarr url-mylar url-get)
ids=()
for label in "${labels[@]}"; do ids+=("$(id_of "$label")"); done
expect "the six ids are all different" test "$(printf '%s\n' "${ids[@]}" | sort -u | wc -l | tr -d ' ')" = 6
expect "the link server has been asked for the three links" wait_until 20 links_asked 3
for id in "${ids[@]}"; do
  wait_until 120 state_is "$id" history:Completed
done

# --- what is no NZB leaves nothing behind. The six jobs have settled, so the counts hold still.
rows_before="$(history_total) $(queue_total) $(nzb_files)"
printf 'this is not an NZB\n' > "$RUN/not-an-nzb.txt"
printf 'not gzip either' > "$RUN/broken.nzb.gz"
call bad-text -H "X-Api-Key: $key" -F "name=@$RUN/not-an-nzb.txt;filename=Not.An.NZB.nzb" \
  "$WEB_URL/api?mode=addfile&cat=tv&output=json"
call bad-gz -H "X-Api-Key: $key" -F "name=@$RUN/broken.nzb.gz;filename=Broken.nzb.gz" \
  "$WEB_URL/api?mode=addfile&cat=tv&output=json"
expect "a text file is no NZB: {\"status\":false,\"nzo_ids\":[]}" \
  test "$(body_of bad-text | jq -c .)" = '{"status":false,"nzo_ids":[]}'
expect "a gzip that is not gzip is no NZB: the same answer" \
  test "$(body_of bad-gz | jq -c .)" = '{"status":false,"nzo_ids":[]}'
expect "they added no row to the queue or to history, and stored no NZB" \
  test "$(history_total) $(queue_total) $(nzb_files)" = "$rows_before"
expect "no upload was left in nzb/tmp" test -z "$(ls -A "$WEB_DIR/nzb/tmp")"

for n in "${!ids[@]}"; do
  id=${ids[$n]} name=${names[$n]} cat=${cats[$n]}
  d=$RUN/evidence/serve-add-job-$name
  mkdir -p "$d"
  slot_of "$id" | jq . > "$d/slot.json"
  expect "$name: Completed in history, under the id the add answered" \
    test "$(jq -r '[.nzo_id, .status] | join(" ")' "$d/slot.json")" = "$id Completed"
  expect "$name: the name is $name and the category $cat" \
    test "$(jq -r '[.name, .category] | join(" ")' "$d/slot.json")" = "$name $cat"
  expect "$name: storage is \$WEB_COMPLETE/$cat/$name" \
    test "$(jq -r .storage "$d/slot.json")" = "$WEB_COMPLETE/$cat/$name"
  expect "$name: the folder holds exactly the served files, byte for byte" tree_equals_expected "$WEB_COMPLETE/$cat/$name"
  expect "$name: one history row, none archived" test "$(history_rows "$id")" = 1
done
expect "the queue is empty" test "$(queue_total)" = 0
expect "no work directory is left" test -z "$(ls -A "$WEB_WORK")"
expect "the link server was asked for each link once, and for nothing else" \
  test "$(sed -n 's/.*"GET \([^ ]*\) HTTP.*/\1/p' "$RUN/links.err" | sort | tr '\n' ' ')" = '/Mylar.S01E05.nzb /Plain.S01E06.nzb /Prowlarr.S01E04.nzb '
finish
