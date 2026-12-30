#!/usr/bin/env bash
# Journey: a watched series, the whole loop, on the real binary (feature: series). A person signs in,
# presses Add, which opens the search with nothing set first, searches TVmaze for the show and adds
# it with every episode monitored, which makes the series category, whose folder is the library. The
# watcher searches the indexer for the episode that has aired, grabs its release, the engine downloads
# the post from the news server into the library's .fusenet folder, and the watcher files the video in
#   <complete_dir>/series/Show (2013)/Season 01/Show (2013) - S01E01 - Episode 1 [1080p WEB-DL].mkv
# byte for byte as it was posted, and the show page says Have. The episode that has not aired is never
# asked for and never downloaded, though the indexer lists a release for it. Removing the show keeps the
# file, and adding it again has it without another download. Needs:
#   PAYLOAD="Show.S01E01.1080p.WEB.h264-FUSE.mkv:300000" scripts/launch.sh --serve --serve-news --serve-indexer --serve-tvmaze
# Writes evidence/series-*/ in the run directory.
#
# usage: scripts/series.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin series

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-series.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${TVMAZE_PORT:-0}" != 0 ] && [ "${INDEXER_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-indexer --serve-tvmaze" >&2; exit 2; }

d=$RUN/evidence/series
mkdir -p "$d"
config=$WEB_DIR/config.toml
library=$WEB_COMPLETE/series
episode=$library/'Show (2013)'/'Season 01'/'Show (2013) - S01E01 - Episode 1 [1080p WEB-DL].mkv'
posted=Show.S01E01.1080p.WEB.h264-FUSE.mkv

password=journey-password-series
printf '%s\n' "$password" | "$FUSENET" auth set-password --config "$config" > "$d/set-password.txt" 2>&1
expect "auth set-password sets the password of the running server" grep -q 'running server reloaded' "$d/set-password.txt"
session=$(curl -si -m 20 -H "Origin: $WEB_URL" --data-urlencode "password=$password" "$WEB_URL/login" |
  sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
expect "a session signs in" test -n "$session"
page() { curl -s -m 30 -b "fusenet_session=$session" "$WEB_URL$1"; }
token() { page /settings/series | sed -n 's/.*name="csrf" value="\([0-9a-f]*\)".*/\1/p' | head -1; }
post() { # PATH field=value...: a form post of the browser's, with its token and origin; prints "status redirect"
  local path=$1 args=() field
  shift
  for field in "$@"; do args+=(--data-urlencode "$field"); done
  curl -s -m 60 -o /dev/null -w '%{http_code} %{redirect_url}' -b "fusenet_session=$session" -H "Origin: $WEB_URL" \
    --data-urlencode "csrf=$(token)" "${args[@]}" "$WEB_URL$path"
}
status_of() { curl -s -m 30 -o /dev/null -w '%{http_code} %{redirect_url}' -b "fusenet_session=$session" "$WEB_URL$1"; }
# episode_states HTML: one line for each episode of a show page, "<number> <state word>".
episode_states() {
  python3 -I -c 'import re, sys
html = sys.stdin.read()
for row in re.findall(r"<tr class=\"episode\".*?</tr>", html, re.S):
    number = re.search(r"col-number[^>]*>(\d+)<", row).group(1)
    word = re.search(r"class=\"state state--(\w+)[ \"]", row).group(1)
    print(number, word)'
}

# --- a fresh server: Series offers Add, and Add is the search, with nothing to set first
page /series > "$d/series-fresh.html"
expect "the Series page counts 0 series and offers Add" \
  sh -c "grep -q 'data-f=\"total\">0 series<' '$d/series-fresh.html' && grep -q 'href=\"/series/add\"' '$d/series-fresh.html'"
expect "Add opens the search" test "$(status_of /series/add)" = "200 "
page /settings/series > "$d/settings-series.html"
expect "Settings, Series is one select of the categories, the series category chosen" \
  sh -c "grep -q '<label for=\"series-category\">Category</label>' '$d/settings-series.html' && grep -q '<option value=\"series\" selected>' '$d/settings-series.html' && grep -q '<option value=\"tv\">' '$d/settings-series.html'"
cp "$config" "$d/config-before.toml"
expect "a name that is no category is refused with 422 and nothing is written" \
  sh -c "[ \"\$(curl -s -m 30 -o /dev/null -w '%{http_code}' -b 'fusenet_session=$session' -H 'Origin: $WEB_URL' --data-urlencode 'csrf=$(token)' --data-urlencode 'category=no-such' '$WEB_URL/settings/series/save')\" = 422 ] && cmp -s '$config' '$d/config-before.toml'"
expect "the weekly alternative limit accepts one" test "$(post /settings/downloads/schedule period=month replacements=1 | cut -d' ' -f1)" = 200
curl -fsS -m 30 -b "fusenet_session=$session" -H "Origin: $WEB_URL" --data-urlencode "csrf=$(token)" "$WEB_URL/settings/downloads/automation" > "$d/schedule.html"
expect "the limit is still one on reopening the schedule" grep -q 'name="replacements".*value="1"' "$d/schedule.html"

expect "the library is not there before a show is grabbed" test ! -e "$library"

# --- search TVmaze, then add
page "/series/add?q=Show" > "$d/add-results.html"
expect "the search lists the show, with its TVmaze id and year" \
  sh -c "grep -q 'id=\"hit-1001\"' '$d/add-results.html' && grep -q 'col-year[^>]*>2013<' '$d/add-results.html'"
expect "the show is added at 1080p with every episode monitored, and the page goes to it" \
  test "$(post /series/add/1001 resolution=1080p monitor=all)" = "303 $WEB_URL/series/1"
expect "its row is Show (2013), one season of two episodes, both monitored, no file" \
  test "$(db "SELECT title, year, folder, tvdb, resolution, monitored, (SELECT COUNT(*) FROM episode WHERE series = 1), (SELECT SUM(monitored) FROM episode WHERE series = 1) FROM series")" = 'Show|2013|Show (2013)|81189|1080p|1|2|2'
indexer_synced "$TVMAZE_URL" "$TVMAZE_REQUESTS"
cp "$TVMAZE_REQUESTS" "$d/tvmaze-requests.txt"
expect "TVmaze was asked for the search by the show's name, then for the show with its cast, its episodes and its other titles" \
  test "$(grep -vE '^/(fence-|search/shows\?q=show$)' "$d/tvmaze-requests.txt" | tr '\n' ' ')" = '/search/shows?q=Show /shows/1001?embed=cast /shows/1001/episodes?specials=1 /shows/1001/akas '
expect "the add made the series category, folder series below complete_dir, with no Newznab category" \
  sh -c "grep -A3 -xF '[[category]]' '$config' | tr '\n' ' ' | grep -qF 'name = \"series\" dir = \"series\" newznab = []'"
expect "adding it again goes to the same show and changes nothing" \
  test "$(post /series/add/1001 resolution=any monitor=none) $(db 'SELECT COUNT(*) FROM series') $(db 'SELECT resolution FROM series')" = "303 $WEB_URL/series/1 1 1080p"

page "/series?view=posters" > "$d/posters.html"
expect "the poster view opens a preview of the show" grep -q 'id="media-preview"' "$d/posters.html"
page /series/1/tvshow.nfo > "$d/tvshow.nfo"
expect "the metadata names the show and its TVDB id" grep -q '<tvshow><title>Show</title>.*>81189</uniqueid>' "$d/tvshow.nfo"

# --- the watcher searches, grabs, downloads and files the episode
wait_until 180 test -f "$episode"
expect "the episode's video is in the library at its fixed name" test -f "$episode"
(cd "$library" && find . -type f | LC_ALL=C sort) > "$d/library-tree.txt"
expect "it is byte for byte the file that was posted" cmp -s "$episode" "$RUN/payload/$posted"
expect "and it is the only file in the library" test "$(cat "$d/library-tree.txt")" = "./Show (2013)/Season 01/Show (2013) - S01E01 - Episode 1 [1080p WEB-DL].mkv"
{ cd "$library" && shasum -a 256 'Show (2013)/Season 01/Show (2013) - S01E01 - Episode 1 [1080p WEB-DL].mkv'; } > "$d/library-sha256.txt"
expect "its hash is the one the server was given" test "$(cut -d' ' -f1 "$d/library-sha256.txt")" = "$(grep "  $posted\$" "$RUN/expected.sha256" | cut -d' ' -f1)"

shows_have() { page /series/1 | grep -q 'state--have'; }
wait_until 60 shows_have
page /series/1 > "$d/show.html"
page /series/1/activity > "$d/activity.html"
expect "the show links to Activity" grep -q '/series/1/activity' "$d/show.html"
expect "the episode and its History entry are in Activity" sh -c "grep -q 'S01E01' '$d/activity.html' && grep -q '/history?job=' '$d/activity.html' && grep -q '>Imported<' '$d/activity.html'"
episode_states < "$d/show.html" > "$d/show-states.txt"
expect "the show page says Have for episode 1, with its quality, and Unaired for episode 2" \
  sh -c "[ \"\$(cat '$d/show-states.txt')\" = \"\$(printf '1 have\n2 unaired')\" ] && grep -q 'state-quality\">1080p<.*> WEB-DL<' '$d/show.html'"
page /series > "$d/series-list.html"
expect "the list says 1 series, with 1 of 1 aired episodes had" \
  sh -c "grep -q 'data-f=\"total\">1 series<' '$d/series-list.html' && grep -q 'col-count.*>1/1<' '$d/series-list.html'"

# --- what the grab was
db "SELECT nzo_id FROM series_grab" > "$d/grab-jobs.txt"
id=$(head -1 "$d/grab-jobs.txt")
expect "one job was grabbed for the show" test "$(lines_of "$d/grab-jobs.txt")" = 1
slot_of "$id" > "$d/slot.json"
expect "it is in history as Completed, in the category series, named for the release" \
  jq -e '.status == "Completed" and .category == "series" and .name == "Show.S01E01.1080p.WEB.h264-FUSE"' "$d/slot.json"
expect "its row says it came from the indexer's release, through the series watcher" \
  test "$(db "SELECT release_indexer, release_title, source, grab_origin, outcome FROM job WHERE nzo_id = '$id'")" = 'Fake|Show.S01E01.1080p.WEB.h264-FUSE|grab|series|completed'
expect "the grab is settled, for episode 1 of the show, at 1080p WEB-DL" \
  test "$(db "SELECT g.quality, g.settled IS NOT NULL, e.season, e.number FROM series_grab g JOIN series_grab_episode ge ON ge.nzo_id = g.nzo_id JOIN episode e ON e.id = ge.episode")" = '1080p WEB-DL|1|1|1'
expect "the episode row holds the file under the library" \
  test "$(db "SELECT file FROM episode WHERE number = 1")" = 'Show (2013)/Season 01/Show (2013) - S01E01 - Episode 1 [1080p WEB-DL].mkv'
expect "the job was published in the library's .fusenet folder" \
  test "$(db "SELECT output_dir FROM job WHERE nzo_id = '$id'")" = "$library/.fusenet"
expect "and its folder there is gone: the video moved out of it" \
  test -z "$(find "$library/.fusenet" -mindepth 1 ! -name replaced)"

# --- the episode that has not aired is left alone, though the indexer lists a release for it
expect "the indexer lists a release for episode 2" \
  test "$(curl -s -m 10 "$INDEXER_URL/api?t=tvsearch&apikey=$INDEXER_KEY&tvdbid=81189&season=1&ep=2&o=json" | grep -c 'S01E02')" -ge 1
# What the watcher asked: the requests of the indexer, less the fences and the search made just above.
watcher_requests() { indexer_synced && grep -vE '^other |o=json' "$INDEXER_REQUESTS" > "$1"; }
watcher_requests "$d/indexer-requests.txt"
expect "the watcher searched the indexer for episode 1 of season 1 by its TheTVDB id, in the TV category" \
  test "$(grep -c -E '^search tvsearch /api\?t=tvsearch&cat=5000&tvdbid=81189&season=1&ep=1&' "$d/indexer-requests.txt")" = 1
expect "it asked for no other episode" \
  test "$(grep '^search tvsearch' "$d/indexer-requests.txt" | grep -c -E '[?&]ep=([02-9]|1[0-9])(&|$)')" = 0
expect "the only NZB it fetched is the release of episode 1, once" \
  test "$(grep '^download ' "$d/indexer-requests.txt" | cut -d' ' -f2 | tr '\n' ' ')" = 'tvdb81189s1e1 '
expect "Search on episode 2 is refused, 404: an episode that has not aired has no Search" \
  test "$(post /series/1/episode/2/search | cut -d' ' -f1)" = 404
expect "and no search waits for it" \
  test "$(db 'SELECT COUNT(*) FROM series_search WHERE finished IS NULL')" = 0
watcher_requests "$d/indexer-requests-after-search.txt"
expect "and it asked the indexer for nothing and fetched no NZB: the episode has not aired" \
  cmp -s "$d/indexer-requests.txt" "$d/indexer-requests-after-search.txt"
expect "no other job was ever made, and the queue holds none" \
  test "$(db 'SELECT COUNT(*) FROM job') $(sab mode=queue | jq '.queue.slots | length')" = '1 0'

# --- Home finds the watched title. A profile preview reads its existing file.
page '/search?q=Show&scope=all' > "$d/home-results.html"
expect "Home links to the watched show" grep -q 'class="title-match" href="/series/1"' "$d/home-results.html"
expect "the same search offers the TV catalog and the releases independently" \
  sh -c "grep -q 'id=\"title-series\" hx-get=\"/series/add?' '$d/home-results.html' && grep -q 'id=\"search-results\" hx-get=\"/search?' '$d/home-results.html'"
before=$(db 'SELECT resolution, upgrade FROM series WHERE id=1')
watcher_requests "$d/before-preview.txt"
curl -fsS -m 30 -b "fusenet_session=$session" -H "Origin: $WEB_URL" -H 'HX-Request: true' \
  --data-urlencode "csrf=$(token)" -d 'profile_action=preview&resolution=1080p&upgrade=1&score_cutoff=5&codec=hevc&audio=atmos&range=dv&language=en' \
  --data-urlencode 'sample=Show.S01E01.1080p.ENG.DoVi.Atmos.HEVC-FUSE{{private-sample}}' \
  "$WEB_URL/series/1/resolution" > "$d/profile-preview.html"
expect "the preview compares the episode already filed and scores the test release" \
  sh -c "grep -q 'S01E01' '$d/profile-preview.html' && grep -q '0 → 20' '$d/profile-preview.html'"
expect "the sample password is absent" test "$(grep -cF private-sample "$d/profile-preview.html")" = 0
expect "preview left the settings alone" test "$(db 'SELECT resolution, upgrade FROM series WHERE id=1')" = "$before"
watcher_requests "$d/after-preview.txt"
expect "preview sent no indexer request" cmp -s "$d/before-preview.txt" "$d/after-preview.txt"

# --- removing the show keeps its files
expect "Remove stops watching the show and goes to /series" test "$(post /series/1/remove)" = "303 $WEB_URL/series"
expect "no show, episode or grab row is left" \
  test "$(db 'SELECT (SELECT COUNT(*) FROM series), (SELECT COUNT(*) FROM episode), (SELECT COUNT(*) FROM series_grab)')" = '0|0|0'
expect "the file is still in the library, as it was" cmp -s "$episode" "$RUN/payload/$posted"
expect "the show's page is gone: 404" test "$(curl -s -m 30 -o /dev/null -w '%{http_code}' -b "fusenet_session=$session" "$WEB_URL/series/1")" = 404

# --- adding it again takes the file that stayed
expect "the show is added again, as another row" \
  test "$(post /series/add/1001 resolution=1080p monitor=all)" = "303 $WEB_URL/series/2"
expect "episode 1 is had at once, from the file in its folder, at the quality its name says" \
  test "$(db "SELECT file, file_size, file_quality FROM episode WHERE series = 2 AND number = 1")" = 'Show (2013)/Season 01/Show (2013) - S01E01 - Episode 1 [1080p WEB-DL].mkv|300000|1080p WEB-DL'
search_over() { test "$(db 'SELECT note FROM series_search WHERE series = 2 AND finished IS NOT NULL')" = 'nothing wanted'; }
wait_until 60 search_over
expect "the search of the show it queued is over, as nothing wanted" search_over
watcher_requests "$d/indexer-requests-after-readd.txt"
expect "and no NZB was fetched for it" \
  test "$(grep '^download ' "$d/indexer-requests-after-readd.txt" | cut -d' ' -f2 | tr '\n' ' ')" = 'tvdb81189s1e1 '
expect "the file is as it was" cmp -s "$episode" "$RUN/payload/$posted"

expect "no indexer key is in a log, an output or a database page of the server" \
  sh -c "! grep -rqF '$INDEXER_KEY' '$WEB_DIR/fusenet.db'* '$WEB_DIR/logs' '$RUN/web.out' '$RUN/web.err'"
finish
