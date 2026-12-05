#!/usr/bin/env bash
# Journey: an app reads the fake indexer through fusenet's per-indexer Newznab feed, `/3/api`
# (feature: serve-newznab-feed). Caps are the indexer's own under fusenet's name; Sonarr's test
# sequence passes (caps, then an id-less tvsearch with `cat` that returns items); every link in the
# feed is fusenet's download link with the feed key and a token; no response, log file or database
# page holds the indexer's key; the keys open the feed as the plan's table says; and the same request
# twice costs the indexer one search. Needs:
#   scripts/launch.sh --serve --serve-news --serve-indexer
# Writes evidence/serve-newznab-feed-*/ in the run directory.
#
# usage: scripts/serve-newznab-feed.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-newznab-feed

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-newznab-feed.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${INDEXER_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-indexer" >&2; exit 2; }

full=$(web_key)
feed=$(feed_key)
nzb=$(web_value nzb_key)

# call LABEL curl-args...: one request, recorded under evidence/serve-newznab-feed-LABEL/ with its headers.
call() {
  local label=$1
  shift
  "$here/capture.sh" "serve-newznab-feed-$label" -- curl -si -m 30 "$@" > /dev/null
}
dir_of() { echo "$RUN/evidence/serve-newznab-feed-$1"; }
body_of() { sed '1,/^\r\{0,1\}$/d' "$(dir_of "$1")/stdout.txt"; }
status_of() { sed -n '1s/^HTTP[^ ]* \([0-9]*\).*/\1/p' "$(dir_of "$1")/stdout.txt"; }
is() { [ "$(status_of "$1")" = "$2" ]; }
# The indexer's request file is written every 100 ms, so it is made current before the count.
searches() { indexer_synced && grep -c '^search ' "$INDEXER_REQUESTS"; }
rss="t=tvsearch&cat=5000,5040&extended=1&offset=0&limit=100"

# --- caps: the indexer's, under fusenet's name
call caps "$WEB_URL/3/api?t=caps&apikey=$feed"
call caps-prowlarr-path "$WEB_URL/api/v1/indexer/3/newznab?t=caps&apikey=$feed"
curl -s -m 10 "$INDEXER_URL/api?t=caps" > "$RUN/indexer-caps.xml"
body_of caps > "$RUN/served-caps.xml"
expect "t=caps answers 200 with a <caps> document" sh -c "[ '$(status_of caps)' = 200 ] && grep -q '<caps>' '$RUN/served-caps.xml'"
expect "the server element says fusenet" grep -q '<server title="fusenet"' "$RUN/served-caps.xml"
expect "the same caps as the indexer sends, but for the server title" \
  test "$(sed 's/<server [^>]*>//' "$RUN/served-caps.xml" | tr -d ' \n')" = "$(sed 's/<server [^>]*>//' "$RUN/indexer-caps.xml" | tr -d ' \n')"
expect "the Prowlarr path /api/v1/indexer/3/newznab answers the same caps" \
  test "$(body_of caps-prowlarr-path)" = "$(body_of caps)"
expect "Sonarr's rule: search takes q, and tv-search takes q or tvdbid with season and ep" \
  sh -c "grep -q '<search available=\"yes\" supportedParams=\"q\"' '$RUN/served-caps.xml' \
    && grep '<tv-search' '$RUN/served-caps.xml' | grep -q 'supportedParams=\"q,season,ep,tvdbid'"
indexer_synced
expect "the indexer was asked for its caps once with fusenet's key, though two paths asked" \
  test "$(grep -c '^caps .*apikey=' "$INDEXER_REQUESTS")" = 1

# --- Sonarr's test: the id-less RSS request returns items
call rss "$WEB_URL/3/api?$rss&apikey=$feed"
expect "the id-less tvsearch with cat answers 200" is rss 200
body_of rss > "$RUN/rss.xml"
feed_links "$RUN/rss.xml" > "$RUN/rss-links.txt"
expect "it has items, 8 of them, each with a size and a date" \
  sh -c "[ \$(grep -c '<item>' '$RUN/rss.xml') = 8 ] && [ \$(grep -c 'enclosure url=.* length=\"[1-9]' '$RUN/rss.xml') = 8 ] && [ \$(grep -c '<pubDate>' '$RUN/rss.xml') = 8 ]"
expect "there is no newznab:response on a per-indexer feed, as Prowlarr's has none" \
  sh -c "! grep -q 'newznab:response' '$RUN/rss.xml'"

# --- the links
origin=${WEB_URL//\//\\/}
expect "every link is $WEB_URL/3/download with the feed key, a 38 character token and a file name" \
  sh -c "[ \$(wc -l < '$RUN/rss-links.txt') = 8 ] && ! grep -qvE '^$WEB_URL/3/download\?apikey=$feed&link=[A-Za-z0-9_-]{38}&file=Show' '$RUN/rss-links.txt'"
expect "the 8 tokens are all different" test "$(sed 's/.*link=\([^&]*\).*/\1/' "$RUN/rss-links.txt" | sort -u | wc -l | tr -d ' ')" = 8
expect "the feed holds neither the indexer's key nor the full key" \
  sh -c "! grep -q -e '$INDEXER_KEY' -e '$full' '$RUN/rss.xml' '$RUN/served-caps.xml'"
placeholders=$(db "SELECT COUNT(*) FROM release WHERE upstream_url LIKE '%{{indexer_key}}%' AND upstream_url NOT LIKE '%$INDEXER_KEY%'")
expect "the 8 releases are in the database with the key replaced by a placeholder" test "$placeholders" = 8
expect "the indexer's key is in no log, no output and no database page of the server" \
  sh -c "! grep -rqF '$INDEXER_KEY' '$WEB_DIR/fusenet.db'* '$WEB_DIR/logs' '$RUN/web.out' '$RUN/web.err'"

# --- who may ask
call no-key "$WEB_URL/3/api?$rss"
call wrong-key "$WEB_URL/3/api?$rss&apikey=wrong"
call nzb-key "$WEB_URL/3/api?$rss&apikey=$nzb"
call full-key "$WEB_URL/3/api?$rss&apikey=$full"
call header-key -H "X-Api-Key: $feed" "$WEB_URL/3/api?$rss"
call no-indexer "$WEB_URL/7/api?t=caps&apikey=$feed"
expect "no key: 401 with Newznab error 100" sh -c "[ '$(status_of no-key)' = 401 ] && grep -q 'code=\"100\"' '$(dir_of no-key)/stdout.txt'"
expect "a wrong key and the NZB key: 401" sh -c "[ '$(status_of wrong-key)' = 401 ] && [ '$(status_of nzb-key)' = 401 ]"
expect "the full key and the feed key as X-Api-Key: 200" sh -c "[ '$(status_of full-key)' = 200 ] && [ '$(status_of header-key)' = 200 ]"
expect "an id no indexer has: 404" is no-indexer 404

# --- the cache and what goes upstream
before=$(searches)
call again "$WEB_URL/3/api?$rss&apikey=$feed"
body_of again > "$RUN/rss-again.xml"
expect "the same RSS request again costs the indexer nothing" test "$(searches)" = "$before"
expect "and its answer is the same, links and all" cmp -s "$RUN/rss.xml" "$RUN/rss-again.xml"
call ids "$WEB_URL/3/api?t=tvsearch&tvdbid=81189&season=0&ep=2&cat=5000&apikey=$feed"
call movie "$WEB_URL/3/api?t=movie&cat=2000&apikey=$feed"
indexer_synced
expect "season 0 went upstream as 00, with the id and the key of the indexer" \
  sh -c "grep '^search tvsearch' '$INDEXER_REQUESTS' | grep -q 'tvdbid=81189' && grep '^search tvsearch' '$INDEXER_REQUESTS' | grep -q 'season=00' && grep '^search tvsearch' '$INDEXER_REQUESTS' | grep -q 'apikey=$INDEXER_KEY'"
expect "an id-less t=movie went upstream as t=search" \
  sh -c "grep '^search search' '$INDEXER_REQUESTS' | grep -q 'cat=2000' && ! grep -q '^search movie' '$INDEXER_REQUESTS'"
expect "fusenet's own keys never went upstream" sh -c "! grep -q -e '$feed' -e '$full' '$INDEXER_REQUESTS'"
finish
