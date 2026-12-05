#!/usr/bin/env bash
# Journey: an app downloads a release through the link in fusenet's feed, and uploads the bytes
# (feature: serve-newznab-grab). The link gives the indexer's NZB, byte for byte, with a file name
# from the stored title; a second download within a day is served from disk and the indexer sees
# one request; uploading the bytes with `addfile` names the release on the job, which completes;
# a takedown (404 or error 300) is a 404 with error 300 and does not hold the indexer; a link with a
# bad token is 404, with a good token and a wrong key 410, and writes no row; the grab limit of the
# launch (3) answers 429 with Retry-After once it is used up, while a repeat of a cached release is
# still served; and after `fusenet auth rotate-key feed` the old links are 410. Needs:
#   scripts/launch.sh --serve --serve-news --serve-indexer
# Writes evidence/serve-newznab-grab-*/ in the run directory.
#
# usage: scripts/serve-newznab-grab.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-newznab-grab

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-newznab-grab.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${INDEXER_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-indexer" >&2; exit 2; }

full=$(web_key)
feed=$(feed_key)

call() {
  local label=$1
  shift
  "$here/capture.sh" "serve-newznab-grab-$label" -- curl -si -m 30 "$@" > /dev/null
}
dir_of() { echo "$RUN/evidence/serve-newznab-grab-$1"; }
body_file() { sed '1,/^\r\{0,1\}$/d' "$(dir_of "$1")/stdout.txt" > "$RUN/serve-newznab-grab-$1.body"; echo "$RUN/serve-newznab-grab-$1.body"; }
status_of() { sed -n '1s/^HTTP[^ ]* \([0-9]*\).*/\1/p' "$(dir_of "$1")/stdout.txt"; }
header_of() { sed -n "s/^$2: *\\(.*\\)\\r\$/\\1/Ip" "$(dir_of "$1")/stdout.txt" | head -1; }
is() { [ "$(status_of "$1")" = "$2" ]; }
# The indexer's request file is written every 100 ms, so it is made current before the count.
downloads() { indexer_synced && grep -c '^download ' "$INDEXER_REQUESTS"; }
rows() { db "SELECT COUNT(*) FROM $1"; }

# --- the feed, and the link of each release (newest first: E01 ... E08)
call feed "$WEB_URL/3/api?t=tvsearch&cat=5000&apikey=$feed"
body_file feed > /dev/null
feed_links "$RUN/serve-newznab-grab-feed.body" > "$RUN/grab-links.txt"
expect "the feed has 8 links" test "$(wc -l < "$RUN/grab-links.txt" | tr -d ' ')" = 8
link_of() { sed -n "${1}p" "$RUN/grab-links.txt"; }
newest=$(link_of 1)

# --- the download
"$here/capture.sh" serve-newznab-grab-nzb -- curl -si -m 30 "$newest" > /dev/null
nzb_body=$(body_file nzb)
expect "the link answers 200 as application/x-nzb" \
  sh -c "[ '$(status_of nzb)' = 200 ] && [ '$(header_of nzb Content-Type)' = application/x-nzb ]"
expect "the body is the indexer's NZB, byte for byte" cmp -s "$nzb_body" "$NZB"
expect "the file name is the release's title, as RFC 6266 filename and filename*" \
  test "$(header_of nzb Content-Disposition)" = 'attachment; filename="Show.S01E01.1080p.WEB.h264-FUSE.nzb"; filename*=UTF-8'"''"'Show.S01E01.1080p.WEB.h264-FUSE.nzb'
expect "the indexer saw one download" test "$(downloads)" = 1
expect "its grab is a row: ok, from the link, not from the cache, with the hash of the bytes" \
  test "$(db "SELECT origin, ok, from_cache, lower(hex(content)) FROM grab")" = "newznab_link|1|0|$(shasum -a 256 "$NZB" | cut -d' ' -f1)"
expect "the NZB is in nzb/ and nothing else is" \
  test "$(ls "$WEB_DIR/nzb" | grep -c '\.nzb$')" = 1

# --- a second download in the day
"$here/capture.sh" serve-newznab-grab-nzb-again -- curl -si -m 30 "$newest" > /dev/null
expect "the same link again gives the same bytes" cmp -s "$(body_file nzb-again)" "$NZB"
expect "and the indexer saw no second download" test "$(downloads)" = 1
expect "the second grab is a row marked from the cache" \
  test "$(db "SELECT from_cache FROM grab ORDER BY id" | tr '\n' ' ')" = '0 1 '

# --- Sonarr uploads the bytes: the job names the release
id=$(sab "mode=addfile&cat=tv&priority=-100" -F "name=@$nzb_body;filename=whatever.nzb;type=application/x-nzb" | jq -r '.nzo_ids[0]')
expect "addfile with the downloaded bytes answers one id" test -n "$id" -a "$id" != null
wait_until 120 state_is "$id" history:Completed
expect "the job completes" state_is "$id" history:Completed
expect "its row names the indexer and the release the bytes came from" \
  test "$(db "SELECT release_indexer, release_title FROM job WHERE nzo_id = '$id'")" = 'Fake|Show.S01E01.1080p.WEB.h264-FUSE'

# --- takedowns: 404 with error 300, and the indexer is not held for it
echo '--takedown tvdb81189s1e2:404' > "$INDEXER_FAULTS"
echo '--takedown tvdb81189s1e3:300' >> "$INDEXER_FAULTS"
indexer_synced
call takedown-404 "$(link_of 2)"
call takedown-300 "$(link_of 3)"
expect "a release the indexer answers 404 for: 404 and error 300" \
  sh -c "[ '$(status_of takedown-404)' = 404 ] && grep -q 'code=\"300\"' '$(dir_of takedown-404)/stdout.txt'"
expect "a release the indexer answers error 300 for: the same" \
  sh -c "[ '$(status_of takedown-300)' = 404 ] && grep -q 'code=\"300\"' '$(dir_of takedown-300)/stdout.txt'"
expect "both grabs are rows that failed" test "$(db "SELECT COUNT(*) FROM grab WHERE ok = 0 AND error IS NOT NULL")" = 2
expect "the indexer is not held for a dead release" \
  test "$(db "SELECT COUNT(*) FROM indexer_state WHERE disabled_until IS NOT NULL")" = 0
: > "$INDEXER_FAULTS"
indexer_synced

# --- the grab limit of the launch is 3: the first, and the two takedowns, used it
before=$(downloads)
call limited "$(link_of 4)"
expect "a fourth download from the indexer in the day: 429" is limited 429
expect "with Retry-After of nearly a day and the words apps match" \
  sh -c "[ \$(( $(header_of limited Retry-After) )) -gt 80000 ] && grep -q 'Request limit reached' '$(dir_of limited)/stdout.txt'"
expect "the indexer was not asked" test "$(downloads)" = "$before"
call cached "$newest"
expect "the release that was downloaded already is still served from disk" is cached 200

# --- links that are not ours or not good write nothing
token=$(sed 's/.*link=\([^&]*\).*/\1/' <<< "$newest")
counts() { echo "$(rows grab) $(rows release) $(rows indexer_event) $(rows warning)"; }
rows_before=$(counts)
call no-key "$WEB_URL/3/download?link=$token"
last=${token: -1}
other=A
[ "$last" = A ] && other=B
call bad-token "$WEB_URL/3/download?apikey=$feed&link=${token%?}$other"
call other-indexer "$WEB_URL/4/download?apikey=$feed&link=$token"
call wrong-key "$WEB_URL/3/download?apikey=wrong&link=$token"
expect "no key: 401" is no-key 401
expect "a token that does not verify: 404, and the same for another indexer's number" \
  sh -c "[ '$(status_of bad-token)' = 404 ] && [ '$(status_of other-indexer)' = 404 ]"
expect "a token that verifies with a wrong key: 410 (the link was ours and is revoked)" is wrong-key 410
expect "they wrote no row of grab, release or indexer_event, and at most the one warning of a missing key" \
  sh -c "[ '$(counts | cut -d' ' -f1-3)' = '$(echo "$rows_before" | cut -d' ' -f1-3)' ] && [ $(counts | cut -d' ' -f4) -le $(( $(echo "$rows_before" | cut -d' ' -f4) + 1 )) ]"

# --- a rotated feed key revokes the links already out
"$here/capture.sh" serve-newznab-grab-rotate -- "$FUSENET" auth rotate-key feed --config "$WEB_DIR/config.toml"
kill -HUP "$(cat "$RUN/web.pid")"
expect "rotate-key feed prints a new 32 character key" \
  test "$(tr -d '\n' < "$(dir_of rotate)/stdout.txt" | wc -c | tr -d ' ')" = 32
new_feed=$(feed_key)
expect "the server takes the new key (SIGHUP rereads the file)" \
  wait_until 20 sh -c "curl -s -o /dev/null -w '%{http_code}' '$WEB_URL/3/api?t=caps&apikey=$new_feed' | grep -q 200"
call revoked "$newest"
expect "the old link: 410, for the key it carries is not the key now" is revoked 410
call renewed "$WEB_URL/3/api?t=tvsearch&cat=5000&apikey=$new_feed"
body_file renewed > /dev/null
feed_links "$RUN/serve-newznab-grab-renewed.body" > "$RUN/grab-links-new.txt"
call fresh "$(sed -n 1p "$RUN/grab-links-new.txt")"
expect "a feed asked for with the new key has links that work" is fresh 200
finish
