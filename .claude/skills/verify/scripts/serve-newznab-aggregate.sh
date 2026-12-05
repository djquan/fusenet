#!/usr/bin/env bash
# Journey: an app reads three fake indexers through fusenet's aggregate Newznab feed,
# /newznab/api and /api?t= (feature: serve-newznab-aggregate). The caps are the union of the
# indexers' under fusenet's name; Sonarr's test sequence passes on both paths; an id-less tvsearch
# reaches every indexer once; the releases come newest first with newznab:response, one post that
# two indexers list is one release and is the better priority's copy; pages of 5 hold all 14
# releases with no repeat; every link is a download link of the indexer that listed it, with the
# feed key and no indexer key; the keys open the feed as the plan's table says; an identical request
# costs the indexers nothing; and an indexer that is rate limited is left out. The launch lists one
# indexer (3, `Show`, 8 episodes); the journey starts two more (4 `Other`, 6 episodes half an hour
# behind it; 5 `Dup`, `Show`'s first three episodes again, with a better priority) and has the
# server reload its config. Needs:
#   scripts/launch.sh --serve --serve-news --serve-indexer
# Writes evidence/serve-newznab-aggregate-*/ in the run directory.
#
# usage: scripts/serve-newznab-aggregate.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-newznab-aggregate

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-newznab-aggregate.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${INDEXER_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-indexer" >&2; exit 2; }

full=$(web_key)
feed=$(feed_key)
nzb=$(web_value nzb_key)

# --- two more indexers, started here and listed in the config the server rereads
extra=()
trap 'kill "${extra[@]}" 2> /dev/null' EXIT
# add_indexer ID NAME SHOW TVDB RELEASES NEWEST PRIORITY: starts a fake indexer and lists it as [[indexer]] ID.
add_indexer() {
  local id=$1 name=$2 show=$3 tvdb=$4 releases=$5 newest=$6 priority=$7 port
  : > "$RUN/indexer-$id.faults"
  : > "$RUN/indexer-$id.requests"
  nohup "$INDEXER" --nzb "$RUN/post.nzb" --api-key "verify-agg-$id-key-0123456789abcdef0123" \
    --show "$show" --tvdb "$tvdb" --releases "$releases" --newest "$newest" \
    --faults-file "$RUN/indexer-$id.faults" --requests-file "$RUN/indexer-$id.requests" \
    > "$RUN/indexer-$id.out" 2> "$RUN/indexer-$id.err" &
  extra+=($!)
  disown
  for _ in $(seq 100); do grep -q '^listening ' "$RUN/indexer-$id.out" && break; sleep 0.1; done
  port=$(sed -n 's/^listening .*:\([0-9]*\)$/\1/p' "$RUN/indexer-$id.out")
  echo "http://127.0.0.1:$port" > "$RUN/indexer-$id.url"
  {
    echo
    echo "[[indexer]]"
    echo "id = $id"
    echo "name = \"$name\""
    echo "url = \"http://127.0.0.1:$port\""
    echo "api_key = \"verify-agg-$id-key-0123456789abcdef0123\""
    echo "allow_private = true"
    echo "priority = $priority"
  } >> "$WEB_DIR/config.toml"
}
add_indexer 4 Other Other 5555 6 1699998200 25
add_indexer 5 Dup Show 81189 3 1700000000 10
reload=$(curl -s -m 20 -X POST -H "X-Api-Key: $full" "$WEB_URL/native/v1/reload")
expect "the server rereads its config with the two new indexers" test "$reload" = '{"reloaded":true}'

call() {
  local label=$1
  shift
  "$here/capture.sh" "serve-newznab-aggregate-$label" -- curl -si -m 30 "$@" > /dev/null
}
dir_of() { echo "$RUN/evidence/serve-newznab-aggregate-$1"; }
body_of() { sed '1,/^\r\{0,1\}$/d' "$(dir_of "$1")/stdout.txt"; }
status_of() { sed -n '1s/^HTTP[^ ]* \([0-9]*\).*/\1/p' "$(dir_of "$1")/stdout.txt"; }
is() { [ "$(status_of "$1")" = "$2" ]; }
requests_of() { echo "$RUN/indexer-$1.requests"; }
# The indexers write their request files every 100 ms; a fence request seen in each file means
# every request before it is there too, and every fault written before it is applied.
all_synced() {
  indexer_synced
  for id in 4 5; do indexer_synced "$(cat "$RUN/indexer-$id.url")" "$(requests_of "$id")"; done
}
searches() { all_synced; grep -c '^search ' "${1:-$INDEXER_REQUESTS}"; }
# titles_of FILE: the title of each <item> of an RSS file, in order, one per line.
titles_of() {
  python3 -I -c 'import sys, xml.etree.ElementTree as E
for item in E.parse(sys.argv[1]).getroot().iter("item"): print(item.findtext("title"))' "$1"
}
# dates_of FILE: the pubDate of each <item> as epoch seconds.
dates_of() {
  python3 -I -c 'import sys, xml.etree.ElementTree as E
from email.utils import parsedate_to_datetime
for item in E.parse(sys.argv[1]).getroot().iter("item"): print(int(parsedate_to_datetime(item.findtext("pubDate")).timestamp()))' "$1"
}
rss="t=tvsearch&cat=5000,5040&extended=1&offset=0&limit=100"

# --- caps: the union, on both paths
call caps "$WEB_URL/newznab/api?t=caps&apikey=$feed"
call caps-api "$WEB_URL/api?t=caps&apikey=$feed"
body_of caps > "$RUN/aggregate-caps.xml"
expect "t=caps answers 200 with a <caps> document that says fusenet and pages of 100" \
  sh -c "[ '$(status_of caps)' = 200 ] && grep -q '<caps>' '$RUN/aggregate-caps.xml' && grep -q '<server title=\"fusenet\"' '$RUN/aggregate-caps.xml' && grep -q '<limits max=\"100\" default=\"100\"' '$RUN/aggregate-caps.xml'"
expect "the caps offer the search functions the indexers have, with their ids" \
  sh -c "grep -q '<search available=\"yes\" supportedParams=\"q\"' '$RUN/aggregate-caps.xml' && grep '<tv-search' '$RUN/aggregate-caps.xml' | grep -q 'supportedParams=\"q,season,ep,tvdbid'"
expect "the categories are the standard ones" grep -q '<category id="5000" name="TV"' "$RUN/aggregate-caps.xml"
expect "/api?t=caps answers the same document" test "$(body_of caps-api)" = "$(body_of caps)"
all_synced
expect "each indexer was asked for its caps once, though two paths asked" \
  test "$(grep -c '^caps .*apikey=' "$INDEXER_REQUESTS") $(grep -c '^caps .*apikey=' "$(requests_of 4)") $(grep -c '^caps .*apikey=' "$(requests_of 5)")" = '1 1 1'

# --- Sonarr's test sequence on both paths: the id-less tvsearch with cat has items
call rss "$WEB_URL/newznab/api?$rss&apikey=$feed"
call rss-api "$WEB_URL/api?$rss&apikey=$feed"
body_of rss > "$RUN/aggregate-rss.xml"
expect "the id-less tvsearch with cat answers 200 on /newznab/api and on /api" sh -c "[ '$(status_of rss)' = 200 ] && [ '$(status_of rss-api)' = 200 ]"
expect "it has 14 items, each with a size and a date: 8 of Show and 6 of Other" \
  sh -c "[ \$(grep -c '<item>' '$RUN/aggregate-rss.xml') = 14 ] && [ \$(grep -c 'enclosure url=.* length=\"[1-9]' '$RUN/aggregate-rss.xml') = 14 ] && [ \$(grep -c '<pubDate>' '$RUN/aggregate-rss.xml') = 14 ]"
expect "it says how many there are: newznab:response offset 0, total 14" grep -q '<newznab:response offset="0" total="14"' "$RUN/aggregate-rss.xml"
expect "/api answers the same feed" test "$(body_of rss-api)" = "$(body_of rss)"
titles_of "$RUN/aggregate-rss.xml" > "$RUN/aggregate-titles.txt"
dates_of "$RUN/aggregate-rss.xml" > "$RUN/aggregate-dates.txt"
expect "every title is there once: one post that two indexers list is one release" \
  test "$(sort -u "$RUN/aggregate-titles.txt" | wc -l | tr -d ' ')" = 14
expect "they come newest first" sh -c "sort -rn '$RUN/aggregate-dates.txt' | cmp -s - '$RUN/aggregate-dates.txt'"
expect "the two indexers' releases alternate, half an hour out of step" \
  test "$(sed 's/\..*//' "$RUN/aggregate-titles.txt" | head -6 | tr '\n' ' ')" = 'Show Other Show Other Show Other '
expect "indexer 3 was asked once, with the request Sonarr sent" \
  test "$(grep -Ec '^search tvsearch.*cat=5000(%2C|,)5040' "$INDEXER_REQUESTS")" = 1
expect "indexers 4 and 5 were asked once each" \
  test "$(grep -c '^search tvsearch' "$(requests_of 4)") $(grep -c '^search tvsearch' "$(requests_of 5)")" = '1 1'

# --- the fold: Dup lists Show's first three episodes with a better priority
feed_links "$RUN/aggregate-rss.xml" > "$RUN/aggregate-links.txt"
paste "$RUN/aggregate-titles.txt" "$RUN/aggregate-links.txt" > "$RUN/aggregate-titles-links.txt"
copies_of_5=$(grep -E '^Show\.S01E0[123]\.' "$RUN/aggregate-titles-links.txt" | grep -c '/5/download')
copies_of_3=$(grep -E '^Show\.S01E0[4-8]\.' "$RUN/aggregate-titles-links.txt" | grep -c '/3/download')
copies_of_4=$(grep -E '^Other\.' "$RUN/aggregate-titles-links.txt" | grep -c '/4/download')
expect "Show.S01E01 to E03 are the copies of indexer 5, which has the better priority" test "$copies_of_5" = 3
expect "Show.S01E04 to E08 are indexer 3's" test "$copies_of_3" = 5
expect "and Other's six are indexer 4's" test "$copies_of_4" = 6

# --- the links
expect "every link is a download link with the feed key, a 38 character token and a file name" \
  sh -c "[ \$(wc -l < '$RUN/aggregate-links.txt') = 14 ] && ! grep -qvE '^$WEB_URL/[345]/download\?apikey=$feed&link=[A-Za-z0-9_-]{38}&file=(Show|Other)' '$RUN/aggregate-links.txt'"
expect "the 14 tokens are all different" test "$(sed 's/.*link=\([^&]*\).*/\1/' "$RUN/aggregate-links.txt" | sort -u | wc -l | tr -d ' ')" = 14
expect "no feed holds an indexer's key or the full key" \
  sh -c "! grep -q -e '$INDEXER_KEY' -e 'verify-agg-' -e '$full' '$RUN/aggregate-rss.xml' '$RUN/aggregate-caps.xml'"
call download "$(grep '/4/download' "$RUN/aggregate-links.txt" | head -1)"
body_of download > "$RUN/aggregate-download.body"
expect "a link of Other's gives the NZB, byte for byte" sh -c "[ '$(status_of download)' = 200 ] && cmp -s '$RUN/aggregate-download.body' '$NZB'"
expect "and Other's indexer saw one download" test "$(all_synced; grep -c '^download ' "$(requests_of 4)")" = 1

# --- pages of 5 over the 14: no repeat, none missing
: > "$RUN/aggregate-paged.txt"
counts=
for offset in 0 5 10 15; do
  call "page-$offset" "$WEB_URL/newznab/api?t=tvsearch&cat=5000,5040&extended=1&offset=$offset&limit=5&apikey=$feed"
  body_of "page-$offset" > "$RUN/aggregate-page-$offset.xml"
  titles_of "$RUN/aggregate-page-$offset.xml" >> "$RUN/aggregate-paged.txt"
  counts="$counts$(grep -c '<item>' "$RUN/aggregate-page-$offset.xml") "
done
expect "four pages of 5 hold 5, 5, 4 and 0 releases" test "$counts" = '5 5 4 0 '
expect "together they are the 14 releases in the order of the one page, with no repeat and none missing" \
  cmp -s "$RUN/aggregate-paged.txt" "$RUN/aggregate-titles.txt"
expect "each page says where it is: offset 10, total 14" grep -q '<newznab:response offset="10" total="14"' "$RUN/aggregate-page-10.xml"
expect "the pages cost the indexers nothing: one search each, still" \
  test "$(searches) $(searches "$(requests_of 4)") $(searches "$(requests_of 5)")" = '1 1 1'

# --- the same request again costs nothing
before=$(searches)
call again "$WEB_URL/newznab/api?$rss&apikey=$feed"
expect "the same RSS request again costs the indexers nothing" test "$(searches)" = "$before"
expect "and its answer is the same, links and all" test "$(body_of again)" = "$(body_of rss)"

# --- an id search reaches the indexers that take the id, and finds the one release
call ids "$WEB_URL/newznab/api?t=tvsearch&tvdbid=5555&season=1&ep=2&cat=5000&apikey=$feed"
body_of ids > "$RUN/aggregate-ids.xml"
expect "tvdbid 5555 season 1 episode 2 finds Other.S01E02 alone" \
  test "$(titles_of "$RUN/aggregate-ids.xml" | tr '\n' ' ')" = 'Other.S01E02.1080p.WEB.h264-FUSE '
all_synced
expect "and went upstream with the id and the indexer's own key, to each indexer that lists tvdbid" \
  sh -c "grep '^search tvsearch' '$(requests_of 4)' | tail -1 | grep -q 'tvdbid=5555' && grep '^search tvsearch' '$(requests_of 4)' | tail -1 | grep -q 'apikey=verify-agg-4-key' && grep '^search tvsearch' '$INDEXER_REQUESTS' | tail -1 | grep -q 'tvdbid=5555'"

# --- who may ask
call no-key "$WEB_URL/newznab/api?$rss"
call wrong-key "$WEB_URL/newznab/api?$rss&apikey=wrong"
call nzb-key "$WEB_URL/newznab/api?$rss&apikey=$nzb"
call full-key "$WEB_URL/newznab/api?$rss&apikey=$full"
call header-key -H "X-Api-Key: $feed" "$WEB_URL/newznab/api?$rss"
call post "$WEB_URL/newznab/api?t=caps&apikey=$feed" -X POST
call api-no-key "$WEB_URL/api?$rss"
expect "no key: 401 with Newznab error 100, on both paths" \
  sh -c "[ '$(status_of no-key)' = 401 ] && [ '$(status_of api-no-key)' = 401 ] && grep -q 'code=\"100\"' '$(dir_of no-key)/stdout.txt'"
expect "a wrong key and the NZB key: 401" sh -c "[ '$(status_of wrong-key)' = 401 ] && [ '$(status_of nzb-key)' = 401 ]"
expect "the full key and the feed key as X-Api-Key: 200" sh -c "[ '$(status_of full-key)' = 200 ] && [ '$(status_of header-key)' = 200 ]"
expect "POST /newznab/api: 405" is post 405

# --- an indexer over its limit is left out and the others answer
echo '--rate-limit 30' > "$RUN/indexer-4.faults"
all_synced
call limited "$WEB_URL/newznab/api?t=tvsearch&cat=5040&apikey=$feed"
body_of limited > "$RUN/aggregate-limited.xml"
expect "with Other rate limited: 200, the 8 releases of Show, none of Other" \
  sh -c "[ '$(status_of limited)' = 200 ] && [ \$(grep -c '<item>' '$RUN/aggregate-limited.xml') = 8 ] && ! grep -q 'Other\.S01' '$RUN/aggregate-limited.xml'"
expect "newznab:response counts what is there" grep -q '<newznab:response offset="0" total="8"' "$RUN/aggregate-limited.xml"
: > "$RUN/indexer-4.faults"

# --- no key anywhere
expect "no indexer key is in a log, an output or a database page of the server" \
  sh -c "! grep -rqF -e '$INDEXER_KEY' -e 'verify-agg-' '$WEB_DIR/fusenet.db'* '$WEB_DIR/logs' '$RUN/web.out' '$RUN/web.err'"
expect "the 17 releases the indexers listed, the 3 folded ones too, are in the database with the key replaced by a placeholder" \
  test "$(db "SELECT COUNT(*) FROM release WHERE upstream_url LIKE '%{{indexer_key}}%' AND upstream_url NOT LIKE '%verify-%'")" = 17
finish
