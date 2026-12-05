#!/usr/bin/env bash
# Journey: a dashboard reads Prowlarr's Tier 2 API (feature: serve-prowlarr-reads). GET /api,
# /ping, /api/v1/system/status, /indexer, /indexer/categories, /indexerstatus, /indexerstats,
# /health, /history and /tag answer with the field names of Prowlarr's OpenAPI (read from
# crates/fusenet-server/tests/shapes/prowlarr-v1.toml) for the full key alone, in a header and in
# the query. The counts are the ones the database holds. An indexer that stops answering is in the
# status list, in its resource and in health, until POST /indexer/testall finds it answering
# again, and the hold and its lifting survive a restart. A search result's grab takes the indexer
# as a string, as Organizr sends it. Needs:
#   scripts/launch.sh --serve --serve-news --serve-indexer
# Writes evidence/serve-prowlarr-reads-*/ in the run directory.
#
# usage: scripts/serve-prowlarr-reads.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-prowlarr-reads

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-prowlarr-reads.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${INDEXER_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-indexer" >&2; exit 2; }

full=$(web_key)
feed=$(feed_key)
nzb=$(web_value nzb_key)
shapes=$ROOT/crates/fusenet-server/tests/shapes/prowlarr-v1.toml
version=$("$FUSENET" --version | awk '{print $2}')

call() {
  local label=$1
  shift
  "$here/capture.sh" "serve-prowlarr-reads-$label" -- curl -si -m 60 "$@" > /dev/null
}
dir_of() { echo "$RUN/evidence/serve-prowlarr-reads-$1"; }
body_of() { sed '1,/^\r\{0,1\}$/d' "$(dir_of "$1")/stdout.txt"; }
status_of() { sed -n '1s/^HTTP[^ ]* \([0-9]*\).*/\1/p' "$(dir_of "$1")/stdout.txt"; }
is() { [ "$(status_of "$1")" = "$2" ]; }
get() { # LABEL PATH: a read with the full key in X-Api-Key, as Homarr sends it
  call "$1" -H "X-Api-Key: $full" "$WEB_URL$2"
}
has() { # LABEL JQ-FILTER: the body of LABEL satisfies the filter
  body_of "$1" | jq -e "$2" > /dev/null
}
fields_of() { # RESOURCE: the field names the shape file gives it, sorted, on one line
  python3 -I -c 'import sys, tomllib
with open(sys.argv[1], "rb") as f: print(" ".join(sorted(tomllib.load(f)["resource"][sys.argv[2]])))' "$shapes" "$1"
}
keys_are() { # LABEL RESOURCE [JQ-PATH]: the object at the path has exactly the fields of the resource
  [ "$(body_of "$1" | jq -r "${3:-.} | keys | join(\" \")")" = "$(fields_of "$2")" ]
}
event_counts() { db "SELECT kind, COUNT(*) FROM indexer_event GROUP BY kind ORDER BY kind" | tr '\n' ' '; }
title() { echo "Show.S01E0$1.1080p.WEB.h264-FUSE"; }

# --- the meta row, the ping and who may ask
call ping "$WEB_URL/ping"
get meta /api
call meta-none "$WEB_URL/api"
call meta-feed -H "X-Api-Key: $feed" "$WEB_URL/api"
call meta-nzb -H "X-Api-Key: $nzb" "$WEB_URL/api"
expect "/ping answers {\"status\":\"OK\"} with no key" sh -c "[ '$(status_of ping)' = 200 ] && [ \"\$(sed '1,/^\r\{0,1\}\$/d' '$(dir_of ping)/stdout.txt')\" = '{\"status\":\"OK\"}' ]"
expect "GET /api with the full key is {\"current\":\"v1\",\"deprecated\":[]}" sh -c "[ '$(status_of meta)' = 200 ] && sed '1,/^\r\{0,1\}\$/d' '$(dir_of meta)/stdout.txt' | jq -e '. == {current: \"v1\", deprecated: []}'"
expect "GET /api with no key, the feed key or the NZB key is 401" sh -c "[ '$(status_of meta-none)' = 401 ] && [ '$(status_of meta-feed)' = 401 ] && [ '$(status_of meta-nzb)' = 401 ]"
call status-none "$WEB_URL/api/v1/system/status"
call status-feed -H "X-Api-Key: $feed" "$WEB_URL/api/v1/system/status"
call indexers-nzb "$WEB_URL/api/v1/indexer?apikey=$nzb"
expect "a read with no key, with the feed key or with the NZB key is 401 with no body" \
  sh -c "[ '$(status_of status-none)' = 401 ] && [ '$(status_of status-feed)' = 401 ] && [ '$(status_of indexers-nzb)' = 401 ] && [ -z \"\$(sed '1,/^\r\{0,1\}\$/d' '$(dir_of status-none)/stdout.txt')\" ]"

# --- system status
get status /api/v1/system/status
expect "system/status is 200" is status 200
expect "it has the fields of Prowlarr's SystemResource and no other" keys_are status SystemResource
expect "it says fusenet, with fusenet's version, an empty url base and a SQLite database" \
  has status ".appName == \"fusenet\" and .version == \"$version\" and .urlBase == \"\" and .databaseType == \"sqLite\" and .isLinux == true and .isNetCore == false"
booted=$(python3 -I -c 'import os, sys; print(int(os.path.getmtime(sys.argv[1])))' "$RUN/web.pid")
expect "its start time is when this run started the server (within 30 s of its pid file)" \
  has status "((.startTime | fromdateiso8601) - $booted | fabs) <= 30"

# --- indexers, before and after the indexer has given its caps
get indexers-before /api/v1/indexer
expect "GET /api/v1/indexer lists the one indexer as an IndexerResource with the fields of the shape file" keys_are indexers-before IndexerResource ".[0]"
expect "it is indexer 3, Fake, enabled, usenet and private, at the indexer's own address, with nothing failing" \
  has indexers-before ". | length == 1 and .[0].id == 3 and .[0].name == \"Fake\" and .[0].enable == true and .[0].protocol == \"usenet\" and .[0].privacy == \"private\" and .[0].indexerUrls == [\"$INDEXER_URL\"] and .[0].status == null and .[0].implementation == \"Newznab\""
call search -H "X-Api-Key: $full" "$WEB_URL/api/v1/search?query=&type=tvsearch&categories=5000"
expect "a search asks the indexer: 8 releases" has search ". | length == 8"
get indexers-after /api/v1/indexer
expect "after it has given its caps the resource has its limits, its categories and its parameters, in Prowlarr's words" \
  has indexers-after ".[0].capabilities | .limitsMax == 100 and .limitsDefault == 100 and .supportsRawSearch == true and (.tvSearchParams | contains([\"tvdbId\", \"q\"])) and (.categories | map(.id) | contains([5000]))"
get categories /api/v1/indexer/categories
expect "/indexer/categories is the standard tree with its sub-categories" \
  has categories "map(.id) | contains([2000, 5000, 7000])"
expect "the categories have the fields of the shape file" keys_are categories IndexerCategory ".[0]"
expect "5000 holds 5040" has categories ".[] | select(.id == 5000) | .subCategories | map(.id) | contains([5040])"

# --- the counts are the database's
call stats "$WEB_URL/api/v1/indexerstats?apikey=$full"
expect "indexerstats, asked as Homepage asks it with the key in the query, has the fields of the shape file" keys_are stats IndexerStatsResource
expect "the indexer's first requests: its caps (an auth query) and the RSS sync of the search" \
  has stats ".indexers | length == 1 and .[0].indexerId == 3 and .[0].indexerName == \"Fake\" and .[0].numberOfAuthQueries == 1 and .[0].numberOfRssQueries == 1 and .[0].numberOfQueries == 0 and .[0].numberOfGrabs == 0 and .[0].numberOfFailedQueries == 0"
expect "the database holds the same events: one caps, one rss" test "$(event_counts)" = "caps|1 rss|1 "
expect "the dashboard's four numbers are numbers" has stats ".indexers[0] | [.numberOfGrabs, .numberOfQueries, .numberOfFailedGrabs, .numberOfFailedQueries] | all(type == \"number\")"

# --- a grab, as Organizr sends it: the indexer's number as a string, the key in the query
call grab -X POST -H 'Content-Type: application/json' -d '{"guid":"tvdb81189s1e1","indexerId":"3"}' "$WEB_URL/api/v1/search?apikey=$full"
expect "POST /api/v1/search with indexerId as a string is 200 with the release" \
  sh -c "[ '$(status_of grab)' = 200 ] && sed '1,/^\r\{0,1\}\$/d' '$(dir_of grab)/stdout.txt' | jq -e '.guid == \"tvdb81189s1e1\" and .indexerId == 3'"
id=$(db "SELECT nzo_id FROM job WHERE release_title = '$(title 1)'")
expect "one job names the release" test -n "$id"
wait_until 120 state_is "$id" history:Completed
expect "the job completes" state_is "$id" history:Completed

# --- history: a record for each request, newest first, as many as the database has
call history -H "X-Api-Key: $full" "$WEB_URL/api/v1/history?pageSize=100"
events=$(db "SELECT COUNT(*) FROM indexer_event")
expect "history has the fields of HistoryResourcePagingResource" keys_are history HistoryResourcePagingResource
expect "its records have the fields of HistoryResource" keys_are history HistoryResource ".records[0]"
expect "it has a record for each event of the database ($events), newest first" \
  has history ".totalRecords == $events and (.records | length) == $events and ([.records[].id] == ([.records[].id] | sort | reverse))"
expect "the kinds are the database's: a caps check is an indexerAuth, and there is one grab" \
  has history "([.records[].eventType] | sort) == [\"indexerAuth\", \"indexerRss\", \"releaseGrabbed\"]"
expect "the grab names who asked: curl, from this machine, and how long it took" \
  has history ".records[0] | .eventType == \"releaseGrabbed\" and .successful == true and (.data.source | startswith(\"curl/\")) and .data.host == \"127.0.0.1\" and (.data.elapsedTime | test(\"^[0-9]+\$\"))"
call history-page -H "X-Api-Key: $full" "$WEB_URL/api/v1/history?page=2&pageSize=2&sortDirection=ascending"
call history-grabs -H "X-Api-Key: $full" "$WEB_URL/api/v1/history?eventType=1"
expect "page 2 of 2 records, oldest first, is the rest: 1 record of 3" has history-page ".page == 2 and .pageSize == 2 and .totalRecords == 3 and (.records | length) == 1 and .sortDirection == \"ascending\""
expect "eventType=1 is the grab alone" has history-grabs ".totalRecords == 1 and .records[0].eventType == \"releaseGrabbed\""
get stats-after /api/v1/indexerstats
expect "the stats count the grab, and the user agent that made it" has stats-after ".indexers[0].numberOfGrabs == 1 and (.userAgents | length) == 1 and .userAgents[0].numberOfGrabs == 1 and .userAgents[0].numberOfQueries == 1 and .hosts == [{host: \"127.0.0.1\", numberOfQueries: 1, numberOfGrabs: 1}]"

# --- tags, health and what is not built
get tags /api/v1/tag
get health-ok /api/v1/health
expect "tag is an empty list, as is health while the indexer works" sh -c "[ \"\$(sed '1,/^\r\{0,1\}\$/d' '$(dir_of tags)/stdout.txt')\" = '[]' ] && [ \"\$(sed '1,/^\r\{0,1\}\$/d' '$(dir_of health-ok)/stdout.txt')\" = '[]' ]"
get tier3-backup /api/v1/system/backup
get tier3-notification /api/v1/notification
get tier3-applications /api/v1/applications
get tier3-config /api/v1/config/host
expect "what Prowlarr has and fusenet does not build (backup, notifications, applications, config) is 404" \
  sh -c "[ '$(status_of tier3-backup)' = 404 ] && [ '$(status_of tier3-notification)' = 404 ] && [ '$(status_of tier3-applications)' = 404 ] && [ '$(status_of tier3-config)' = 404 ]"

# --- the indexer stops answering
echo '--error 503:900:down' > "$INDEXER_FAULTS"
indexer_synced
call down-search -H "X-Api-Key: $full" "$WEB_URL/api/v1/search?query=other&type=search"
now=$(date +%s)
get down-status /api/v1/indexerstatus
get down-indexers /api/v1/indexer
get down-health /api/v1/health
call down-failed -H "X-Api-Key: $full" "$WEB_URL/api/v1/history?successful=false"
expect "a search that every indexer fails is 200 and an empty list" sh -c "[ '$(status_of down-search)' = 200 ] && [ \"\$(sed '1,/^\r\{0,1\}\$/d' '$(dir_of down-search)/stdout.txt')\" = '[]' ]"
expect "indexerstatus lists the indexer, held for five minutes, with the fields of the shape file" keys_are down-status IndexerStatusResource ".[0]"
expect "it is held until five minutes from now and failed just now" \
  has down-status ".[0] | .indexerId == 3 and (.disabledTill | fromdateiso8601) >= $((now + 290)) and (.disabledTill | fromdateiso8601) <= $((now + 310)) and (.mostRecentFailure | fromdateiso8601) >= $((now - 10)) and .initialFailure == .mostRecentFailure"
expect "the indexer's resource carries the same status" test "$(body_of down-indexers | jq -c '.[0].status')" = "$(body_of down-status | jq -c '.[0]')"
expect "health says every indexer is unavailable, as an error of the indexer status check" \
  has down-health ". == [{id: 1, source: \"IndexerStatusCheck\", type: \"error\", message: \"All indexers are unavailable due to failures\", wikiUrl: null}]"
expect "the history has the failed query, with the reason" has down-failed ".totalRecords == 1 and .records[0].eventType == \"indexerQuery\" and .records[0].successful == false and (.records[0].data.error | contains(\"down\"))"

# --- testall finds it still down: 400 with the reason, as Prowlarr's is
call testall-down -X POST -H "X-Api-Key: $full" "$WEB_URL/api/v1/indexer/testall"
expect "POST /api/v1/indexer/testall is 400 with the indexer invalid and why" \
  sh -c "[ '$(status_of testall-down)' = 400 ] && sed '1,/^\r\{0,1\}\$/d' '$(dir_of testall-down)/stdout.txt' | jq -e '. == [{id: 3, isValid: false, validationFailures: [{propertyName: \"\", errorMessage: \"The indexer is not answering\", severity: \"error\"}]}]'"
expect "it is a POST: a GET is 405 with Allow: POST" sh -c "curl -si -m 20 -H 'X-Api-Key: $full' '$WEB_URL/api/v1/indexer/testall' | head -20 | grep -qi '^allow: POST' "

# --- it is held across a restart, and so is the lifting of the hold
get before-restart /api/v1/indexerstatus
stop_web
start_web
wait_until 20 wait_web_ready
get restarted-status /api/v1/indexerstatus
expect "after a restart the hold, its date and its failures are read from the store before anyone asks the indexer" \
  test "$(body_of restarted-status | jq -c '.[0]')" = "$(body_of before-restart | jq -c '.[0]')" -a "$(body_of before-restart | jq -r 'length')" = 1
: > "$INDEXER_FAULTS"
indexer_synced
call testall-up -X POST -H "X-Api-Key: $full" "$WEB_URL/api/v1/indexer/testall"
get up-status /api/v1/indexerstatus
get up-health /api/v1/health
expect "with the indexer answering, testall is 200 with it valid" \
  sh -c "[ '$(status_of testall-up)' = 200 ] && sed '1,/^\r\{0,1\}\$/d' '$(dir_of testall-up)/stdout.txt' | jq -e '. == [{id: 3, isValid: true, validationFailures: []}]'"
expect "the test lifted the hold: no status and no health message" has up-status ". == []"
expect "health is empty again" has up-health ". == []"
stop_web
start_web
wait_until 20 wait_web_ready
get lifted-status /api/v1/indexerstatus
expect "the lifting outlasts a restart" has lifted-status ". == []"

# --- a user agent is text
curl -s -m 30 -o /dev/null -H 'User-Agent: <script>alert(1)</script>' "$WEB_URL/newznab/api?t=search&q=show&apikey=$feed"
call hostile-history -H "X-Api-Key: $full" "$WEB_URL/api/v1/history?eventType=2"
expect "a hostile user agent is a string in the history and nothing else, in JSON" \
  sh -c "[ '$(status_of hostile-history)' = 200 ] && grep -qi '^content-type: application/json' '$(dir_of hostile-history)/stdout.txt' && sed '1,/^\r\{0,1\}\$/d' '$(dir_of hostile-history)/stdout.txt' | jq -e '.records[0].data.source == \"<script>alert(1)</script>\"'"

# --- what was said stays out of every answer
expect "the indexer's key, the full key and the NZB key are in no answer (the feed key is in the links of a search, as it is meant to be)" \
  sh -c "! grep -qF -e '$INDEXER_KEY' -e '$full' -e '$nzb' '$RUN'/evidence/serve-prowlarr-reads-*/stdout.txt"
finish
