#!/usr/bin/env bash
# Journey: an app searches the fake indexer through Prowlarr's /api/v1/search and grabs a release
# (feature: serve-api-search). A search is a JSON list of ReleaseResource with the 32 fields Prowlarr
# has, the link of fusenet's own as downloadUrl, and only the full key may ask. POST /api/v1/search
# with a guid and an indexerId grabs the release: the job completes in the category of the release's
# Newznab number, with the files of the release, and its row in history names the indexer and the
# release; a release no search listed is 404, one the indexer has taken down is 409 with no job, and
# the bulk form grabs what it can. The launch's grab limit (3) answers the fourth with 409. Needs:
#   scripts/launch.sh --serve --serve-news --serve-indexer
# Writes evidence/serve-api-search-*/ in the run directory.
#
# usage: scripts/serve-api-search.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-api-search

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-api-search.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${INDEXER_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-indexer" >&2; exit 2; }

full=$(web_key)
feed=$(feed_key)
nzb=$(web_value nzb_key)

call() {
  local label=$1
  shift
  "$here/capture.sh" "serve-api-search-$label" -- curl -si -m 30 "$@" > /dev/null
}
dir_of() { echo "$RUN/evidence/serve-api-search-$1"; }
body_of() { sed '1,/^\r\{0,1\}$/d' "$(dir_of "$1")/stdout.txt"; }
status_of() { sed -n '1s/^HTTP[^ ]* \([0-9]*\).*/\1/p' "$(dir_of "$1")/stdout.txt"; }
is() { [ "$(status_of "$1")" = "$2" ]; }
post() { # LABEL PATH JSON
  call "$1" -X POST -H "X-Api-Key: $full" -H 'Content-Type: application/json' -d "$3" "$WEB_URL$2"
}
title() { echo "Show.S01E0$1.1080p.WEB.h264-FUSE"; }
jobs_of() { db "SELECT nzo_id FROM job WHERE release_title = '$(title "$1")'"; }
fields='age ageHours ageMinutes categories commentUrl downloadClientId downloadUrl fileName files grabs guid id imdbId indexer indexerFlags indexerId infoHash infoUrl leechers magnetUrl posterUrl protocol publishDate releaseHash seeders size sortTitle subGroup title tmdbId tvMazeId tvdbId'

# --- a search is a list of releases
list="$WEB_URL/api/v1/search?query=&type=tvsearch&categories=5000"
call list -H "X-Api-Key: $full" "$list"
body_of list > "$RUN/search-list.json"
expect "the search answers 200 as JSON" sh -c "[ '$(status_of list)' = 200 ] && grep -qi '^content-type: application/json' '$(dir_of list)/stdout.txt'"
expect "it is a list of the 8 releases, newest first" \
  test "$(jq -r '[.[].title] | join(" ")' "$RUN/search-list.json")" = "$(for n in 1 2 3 4 5 6 7 8; do title $n; done | tr '\n' ' ' | sed 's/ $//')"
expect "each has the 32 fields of Prowlarr's ReleaseResource, and no other" \
  test "$(jq -r '.[0] | keys | join(" ")' "$RUN/search-list.json")" = "$fields"
expect "the indexer is the one that listed it, the protocol usenet, the size and the date there" \
  sh -c "jq -e '.[0] | .indexerId == 3 and .indexer == \"Fake\" and .protocol == \"usenet\" and .size > 0 and .publishDate == \"2023-11-14T22:13:20Z\" and .guid == \"tvdb81189s1e1\"' '$RUN/search-list.json'"
expect "the categories are the release's own, with their names" \
  sh -c "jq -e '.[0].categories | map(.id) == [5000, 5040] and all(.name != null and .description == null and .subCategories == [])' '$RUN/search-list.json'"
expect "the downloadUrl is fusenet's link with the feed key and a token, and holds no indexer key" \
  sh -c "jq -r '.[].downloadUrl' '$RUN/search-list.json' | grep -cE '^$WEB_URL/3/download\?apikey=$feed&link=[A-Za-z0-9_-]{38}&file=Show' | grep -qx 8 && ! grep -q -e '$INDEXER_KEY' -e '$full' '$RUN/search-list.json'"
# --- who may search
call no-key "$list"
call feed-key "$list&apikey=$feed"
call nzb-key "$list&apikey=$nzb"
call full-param "$list&apikey=$full"
expect "no key, the feed key and the NZB key: 401 with no body" \
  sh -c "[ '$(status_of no-key)' = 401 ] && [ '$(status_of feed-key)' = 401 ] && [ '$(status_of nzb-key)' = 401 ] && [ -z \"\$(sed '1,/^\r\{0,1\}\$/d' '$(dir_of no-key)/stdout.txt')\" ]"
expect "the full key as apikey: 200" is full-param 200

# --- the parameters
call page -H "X-Api-Key: $full" "$WEB_URL/api/v1/search?query=&type=tvsearch&limit=3&offset=2"
call by-title -H "X-Api-Key: $full" "$WEB_URL/api/v1/search?query=s01e05&type=search"
call no-indexer -H "X-Api-Key: $full" "$WEB_URL/api/v1/search?query=&indexerIds=-2"
call bad-type -H "X-Api-Key: $full" "$WEB_URL/api/v1/search?type=nonsense"
expect "limit 3 offset 2 is the third to the fifth of the list" \
  test "$(body_of page | jq -r '[.[].title] | join(" ")')" = "$(for n in 3 4 5; do title $n; done | tr '\n' ' ' | sed 's/ $//')"
expect "a query is text: s01e05 finds one release" test "$(body_of by-title | jq -r '[.[].title] | join(" ")')" = "$(title 5)"
expect "indexerIds=-2, the torrent indexers, finds nothing" test "$(body_of no-indexer | jq -c .)" = '[]'
expect "a type that is not one is 400 with a message" \
  sh -c "[ '$(status_of bad-type)' = 400 ] && body_of=\$(sed '1,/^\r\{0,1\}\$/d' '$(dir_of bad-type)/stdout.txt') && echo \"\$body_of\" | jq -e '.message | length > 0'"

# --- a grab: a job that completes, and a history row that names the release
post grab /api/v1/search '{"guid":"tvdb81189s1e2","indexerId":3}'
expect "POST /api/v1/search with a guid and an indexerId answers 200 with the release" \
  sh -c "[ '$(status_of grab)' = 200 ] && sed '1,/^\r\{0,1\}\$/d' '$(dir_of grab)/stdout.txt' | jq -e '.guid == \"tvdb81189s1e2\" and .title == \"$(title 2)\"'"
id=$(jobs_of 2)
expect "one job names the release" test -n "$id" -a "$(wc -l <<< "$id" | tr -d ' ')" = 1
wait_until 120 state_is "$id" history:Completed
expect "the job completes" state_is "$id" history:Completed
slot_of "$id" > "$RUN/search-slot.json"
expect "its history row is named for the release, and is in the category of 5000: tv" \
  jq -e ".name == \"$(title 2)\" and .category == \"tv\"" "$RUN/search-slot.json"
storage=$(jq -r .storage "$RUN/search-slot.json")
expect "its folder is $WEB_COMPLETE/tv/$(title 2), and holds the files of the post, byte for byte" \
  sh -c "[ '$storage' = '$WEB_COMPLETE/tv/$(title 2)' ] && cd '$storage' && shasum -a 256 -c '$RUN/expected.sha256'"
expect "the row says which indexer and release it came from, by which door, and that it finished" \
  test "$(db "SELECT release_indexer, release_title, source, grab_origin, phase, outcome FROM job WHERE nzo_id = '$id'")" = "Fake|$(title 2)|grab|api_v1|finished|completed"
expect "and links to the release row" \
  test "$(db "SELECT j.release_id = r.id FROM job j JOIN release r ON r.guid = 'tvdb81189s1e2' WHERE j.nzo_id = '$id'")" = 1
expect "its grab is a row from api_v1, fetched, with the hash of the NZB" \
  test "$(db "SELECT origin, ok, from_cache, lower(hex(content)) FROM grab WHERE origin = 'api_v1'")" = "api_v1|1|0|$(shasum -a 256 "$NZB" | cut -d' ' -f1)"

# --- the link of a release that was grabbed is served from the copy the grab left
call link "$(jq -r '.[1].downloadUrl' "$RUN/search-list.json")"
expect "the downloadUrl of the grabbed release gives the indexer's NZB, from disk" \
  sh -c "[ '$(status_of link)' = 200 ] && sed '1,/^\r\{0,1\}\$/d' '$(dir_of link)/stdout.txt' | cmp -s - '$NZB'"

# --- a release no search has listed, and one that has been taken down
post unknown /api/v1/search '{"guid":"no-such-guid","indexerId":3}'
echo '--takedown tvdb81189s1e3:404' > "$INDEXER_FAULTS"
indexer_synced
post taken-down /api/v1/search '{"guid":"tvdb81189s1e3","indexerId":3}'
expect "a guid no search listed: 404 with a message" \
  sh -c "[ '$(status_of unknown)' = 404 ] && sed '1,/^\r\{0,1\}\$/d' '$(dir_of unknown)/stdout.txt' | jq -e '.message | length > 0'"
expect "a release the indexer has taken down: 409 with a message" \
  sh -c "[ '$(status_of taken-down)' = 409 ] && sed '1,/^\r\{0,1\}\$/d' '$(dir_of taken-down)/stdout.txt' | jq -e '.message | length > 0'"
expect "neither made a job, and the takedown is a grab that failed" \
  test "$(db "SELECT COUNT(*) FROM job") $(db "SELECT COUNT(*) FROM grab WHERE ok = 0 AND error IS NOT NULL")" = '1 1'

# --- the bulk form grabs what it can
post bulk /api/v1/search/bulk '[{"guid":"tvdb81189s1e4","indexerId":3},{"guid":"unknown","indexerId":3},{"guid":"tvdb81189s1e3","indexerId":3}]'
expect "the bulk grab answers the releases it grabbed, in the order asked: the first only is there" \
  sh -c "[ '$(status_of bulk)' = 200 ] && sed '1,/^\r\{0,1\}\$/d' '$(dir_of bulk)/stdout.txt' | jq -e 'map(.guid) == [\"tvdb81189s1e4\"]'"
id4=$(jobs_of 4)
wait_until 120 state_is "$id4" history:Completed
expect "the release the bulk form grabbed completes" state_is "$id4" history:Completed

# --- the indexer's grab limit is 3: the first grab, the takedown and the bulk grab's first used it
post limited /api/v1/search '{"guid":"tvdb81189s1e5","indexerId":3}'
expect "a fourth grab from the indexer in the day: 409, and no job" \
  sh -c "[ '$(status_of limited)' = 409 ] && [ -z \"$(jobs_of 5)\" ]"
expect "the indexer saw 3 requests for an NZB: the first grab, the takedown and the bulk grab's first, and not the one that was refused" \
  test "$(indexer_synced; grep -c '^download ' "$INDEXER_REQUESTS")" = 3
: > "$INDEXER_FAULTS"

# --- what was said stays out of the logs
expect "no indexer key is in a log, an output or a database page of the server" \
  sh -c "! grep -rqF '$INDEXER_KEY' '$WEB_DIR/fusenet.db'* '$WEB_DIR/logs' '$RUN/web.out' '$RUN/web.err'"
finish
