#!/usr/bin/env bash
# Journey: a watched movie, the whole loop, on the real binary (feature: movies). A person signs in and
# presses Add on Movies with no key of TMDB, which goes to Settings, Movies. A wrong key fails its Test
# and is not saved; the right one passes, and the save goes on to the search. Film (2020) is found and
# added at 1080p. The indexer lists a cam, a trilogy, a remake of 1987 and one good release of it, and the
# watcher grabs the good one alone, which the engine downloads from the news server and the watcher files as
#   <complete_dir>/films/Film (2020)/Film (2020) [1080p WEB-DL].mkv
# byte for byte as it was posted. Film Returns, in cinemas since yesterday, is never asked for by the
# watcher, though the indexer lists a release of it; a Search a person asks for finds its cam and leaves it.
# Removing the movie keeps the file, and adding it again has it without another download. Needs:
#   PAYLOAD="Film.2020.1080p.WEB-DL.H264-FUSE.mkv:300000" scripts/launch.sh --serve --serve-news --serve-tmdb
# The journey starts its own indexer. Writes evidence/movies/ in the run directory.
#
# usage: scripts/movies.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin movies

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-movies.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${TMDB_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-tmdb" >&2; exit 2; }

d=$RUN/evidence/movies
mkdir -p "$d"
config=$WEB_DIR/config.toml
library=$WEB_COMPLETE/films
filed=$library/'Film (2020)'/'Film (2020) [1080p WEB-DL].mkv'
posted=Film.2020.1080p.WEB-DL.H264-FUSE.mkv
year=$(date -u -d yesterday +%Y)
indexer_key=verify-movies-key-0123456789abcdef0123
wrong_key=ffeeddccbbaa99887766554433221100

# --- an indexer that lists what a person would not want, and one good release
[ -x "$INDEXER" ] || (cd "$ROOT" && cargo build -q -p fusenet-testserver --example serve-indexer)
entry() { # TITLE TMDB
  printf '{"title": "%s", "guid": "%s", "posted": 1700000000, "size": 300000, "nzb": "%s", "categories": [2000], "tmdb": %s}' \
    "$1" "$1" "$RUN/post.nzb" "$2"
}
{
  echo "[$(entry Film.2020.2160p.HDCAM.x264-FUSE 603),"
  entry Film.Trilogy.2020.1080p.BluRay.x264-FUSE 603; echo ,
  entry Film.1987.1080p.BluRay.x264-FUSE null; echo ,
  entry Film.2020.1080p.WEB-DL.H264-FUSE 603; echo ,
  echo "$(entry "Film.Returns.$year.1080p.HDTS.x264-FUSE" 604)]"
} > "$RUN/movies-catalog.json"
: > "$RUN/movies-indexer.requests"
nohup "$INDEXER" --catalog "$RUN/movies-catalog.json" --api-key "$indexer_key" \
  --requests-file "$RUN/movies-indexer.requests" > "$RUN/movies-indexer.out" 2> "$RUN/movies-indexer.err" &
indexer_pid=$!
disown
trap 'kill "$indexer_pid" 2> /dev/null' EXIT
listening() { grep -q '^listening ' "$RUN/movies-indexer.out"; }
wait_until 10 listening
port=$(sed -n 's/^listening .*:\([0-9]*\)$/\1/p' "$RUN/movies-indexer.out")
url=http://127.0.0.1:$port
{
  echo
  echo "[[indexer]]"
  echo "id = 3"
  echo "name = \"Fake\""
  echo "url = \"$url\""
  echo "api_key = \"$indexer_key\""
  echo "allow_private = true"
} >> "$config"
expect "the server rereads its config with the indexer" test "$(reload_web)" = 200

password=journey-password-movies
printf '%s\n' "$password" | "$FUSENET" auth set-password --config "$config" > "$d/set-password.txt" 2>&1
session=$(curl -si -m 20 -H "Origin: $WEB_URL" --data-urlencode "password=$password" "$WEB_URL/login" |
  sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
expect "a session signs in" test -n "$session"
page() { curl -s -m 30 -b "fusenet_session=$session" "$WEB_URL$1"; }
token() { page /settings/movies | sed -n 's/.*name="csrf" value="\([0-9a-f]*\)".*/\1/p' | head -1; }
send() { # PATH field=value...: a form post of the browser's; the answer's body
  local path=$1 args=() field
  shift
  for field in "$@"; do args+=(--data-urlencode "$field"); done
  curl -s -m 60 "${out[@]}" -b "fusenet_session=$session" -H "Origin: $WEB_URL" \
    --data-urlencode "csrf=$(token)" "${args[@]}" "$WEB_URL$path"
}
out=()
post() { local out=(-o /dev/null -w '%{http_code} %{redirect_url}'); send "$@"; }
status_of() { curl -s -m 30 -o /dev/null -w '%{http_code} %{redirect_url}' -b "fusenet_session=$session" "$WEB_URL$1"; }
state_of() { page "$1" | sed -n 's/.*class="state state--\([a-z]*\).*/\1/p' | head -1; }

# --- no key yet: Add goes to the one place that has it
page /movies > "$d/movies-fresh.html"
expect "the Movies page counts 0 movies and offers Add" \
  sh -c "grep -q 'data-f=\"total\">0 movies<' '$d/movies-fresh.html' && grep -q 'href=\"/movies/add\"' '$d/movies-fresh.html'"
expect "with no key, Add goes to Settings, Movies" \
  test "$(status_of /movies/add)" = "303 $WEB_URL/settings/movies?then=add"
form=(region=US category=films dir=films was_dir=films was_api_key= then=add)
expect "a wrong key fails its Test" \
  sh -c "printf %s \"\$1\" | grep -q 'The API key was refused.'" _ "$(send /settings/movies/test "api_key=$wrong_key" "${form[@]}")"
expect "and is refused by Save, 422, and not written" \
  test "$(post /settings/movies/save "api_key=$wrong_key" "${form[@]}") $(grep -c "$wrong_key" "$config")" = "422  0"
expect "the right key passes its Test" \
  sh -c "printf %s \"\$1\" | grep -q 'Connected ('" _ "$(send /settings/movies/test "api_key=$TMDB_KEY" "${form[@]}")"
expect "its save goes on to the search" \
  test "$(post /settings/movies/save "api_key=$TMDB_KEY" "${form[@]}")" = "303 $WEB_URL/movies/add"
page /settings/movies > "$d/settings.html"
expect "Settings masks the key" sh -c "! grep -q '$TMDB_KEY' '$d/settings.html' && grep -q 'name=\"was_api_key\"' '$d/settings.html'"

# --- search TMDB, then add
page "/movies/add?q=film" > "$d/add-results.html"
expect "the search lists both films" \
  sh -c "grep -q 'id=\"hit-603\"' '$d/add-results.html' && grep -q 'id=\"hit-604\"' '$d/add-results.html'"
expect "TMDB is credited once, on Settings, Movies" \
  test "$(grep -c 'not endorsed, certified' "$d/settings.html") $(grep -c 'not endorsed, certified' "$d/add-results.html")" = '1 0'
expect "Film is added at 1080p, and the page goes to it" \
  test "$(post /movies/add/603 resolution=1080p)" = "303 $WEB_URL/movies/1"
watchlist='[{"movie":{"ids":{"tmdb":603}}},{"movie":{"ids":{"tmdb":604}}}]'
expect "a Trakt watchlist queues the second movie" \
  test "$(post /movies/discover/import "watchlist=$watchlist")" = "303 $WEB_URL/movies/discover"
imported() { test "$(db 'SELECT count(*) FROM movie WHERE tmdb = 604')" = 1; }
wait_until 60 imported
expect "Film Returns is added and the first movie keeps its resolution" \
  test "$(db 'SELECT count(*) FROM movie_watchlist') $(db 'SELECT resolution FROM movie WHERE tmdb = 603')" = '0 1080p'
expect "their rows have their folders and what they are wanted in" \
  test "$(db "SELECT group_concat(folder || '|' || resolution, ' ') FROM (SELECT * FROM movie ORDER BY id)")" = "Film (2020)|1080p Film Returns ($year)|any"
expect "the add made the category films, with no Newznab category" \
  sh -c "grep -A3 -xF '[[category]]' '$config' | tr '\n' ' ' | grep -qF 'name = \"films\" dir = \"films\" newznab = []'"

# --- the watcher searches, grabs, downloads and files it
wait_until 180 test -f "$filed"
expect "the video is in the library as Title (Year)/Title (Year) [quality]" test -f "$filed"
expect "it is byte for byte the file that was posted" cmp -s "$filed" "$RUN/payload/$posted"
(cd "$library" && find . -type f | LC_ALL=C sort) > "$d/library-tree.txt"
expect "and it is the only file in the library" test "$(cat "$d/library-tree.txt")" = "./Film (2020)/Film (2020) [1080p WEB-DL].mkv"
has_it() { [ "$(state_of /movies/1)" = have ]; }
wait_until 60 has_it
expect "its page says Have" has_it
page /movies/1/activity > "$d/activity.html"
expect "Activity records the film, its import and the schedule" sh -c "grep -q 'Film.2020.1080p' '$d/activity.html' && grep -q '>Imported<' '$d/activity.html' && grep -q '>Next search<' '$d/activity.html'"
page "/movies?view=posters&preview=1" > "$d/posters.html"
expect "the poster view opens a preview of Film" grep -q '<h2>Film (2020)</h2>' "$d/posters.html"
page /movies/1/movie.nfo > "$d/movie.nfo"
expect "the metadata names Film and its TMDB id" grep -q '<movie><title>Film</title>.*>603</uniqueid>' "$d/movie.nfo"
page /movies/discover/recommendations/603 > "$d/recommendations.html"
expect "the other movie is a recommendation and already watched" grep -q 'href="/movies/2">Added' "$d/recommendations.html"
requests() { indexer_synced "$url" "$RUN/movies-indexer.requests" && grep -v '^other ' "$RUN/movies-indexer.requests" > "$1"; }
requests "$d/indexer-requests.txt"
expect "it was asked for by its ids, in the movies category" \
  grep -q -E '^search movie /api\?t=movie&cat=2000&.*tmdbid=603' "$d/indexer-requests.txt"
expect "only the good release was fetched: no cam, no trilogy, no remake" \
  test "$(grep '^download ' "$d/indexer-requests.txt" | cut -d' ' -f2 | tr '\n' ' ')" = "Film.2020.1080p.WEB-DL.H264-FUSE "
expect "its job is of the movies watcher, in the category films" \
  test "$(db "SELECT grab_origin, category, outcome FROM job")" = "movie|films|completed"
expect "and its folder below .fusenet is gone" test -z "$(find "$library/.fusenet" -mindepth 1 ! -name replaced)"

# --- the one in cinemas is left alone
expect "Film Returns says that it is in cinemas" sh -c "printf %s \"\$1\" | grep -q '>In cinemas<'" _ "$(page /movies/2)"
expect "the watcher never asked for it" test "$(grep -c 'tmdbid=604' "$d/indexer-requests.txt")" = 0
expect "a person's Search of it is taken" test "$(post /movies/2/search | cut -d' ' -f1)" = 303
searched() { test "$(db 'SELECT note FROM movie_search WHERE movie = 2 AND finished IS NOT NULL')" = 'only a cam found'; }
expect "the manual search finishes with only a cam found" wait_until 60 searched
requests "$d/indexer-requests-after-search.txt"
expect "it asks the indexer, finds only a telesync, and leaves it" \
  sh -c "grep -q 'tmdbid=604' '$d/indexer-requests-after-search.txt' && [ \$(grep -c '^download ' '$d/indexer-requests-after-search.txt') = 1 ]"

# --- removing it keeps the file, and adding it again takes the file
expect "Remove goes to /movies" test "$(post /movies/1/remove)" = "303 $WEB_URL/movies"
expect "the file is as it was, and the page is gone" \
  test "$(cmp -s "$filed" "$RUN/payload/$posted" && echo same) $(status_of /movies/1)" = "same 404 "
expect "it is added again, as another row" test "$(post /movies/add/603 resolution=1080p)" = "303 $WEB_URL/movies/3"
expect "and is had at once, from the file in its folder" \
  test "$(db 'SELECT file, file_size, file_quality FROM movie WHERE id = 3')" = 'Film (2020)/Film (2020) [1080p WEB-DL].mkv|300000|1080p WEB-DL'
requests "$d/indexer-requests-after-readd.txt"
expect "with no other download" test "$(grep -c '^download ' "$d/indexer-requests-after-readd.txt")" = 1

# --- an extra library keeps a separate copy of the same title
extra=$RUN/extra-films
mkdir -p "$extra/Film (2020)"
cp "$filed" "$extra/Film (2020)/copy.mkv"
expect "Settings accepts a separate movie library" \
  test "$(post /settings/library/roots source=movies "path=$extra")" = "303 $WEB_URL/settings/import"
expect "the default copy stays in place on removal" \
  test "$(post /movies/3/remove)" = "303 $WEB_URL/movies"
send /settings/library/preview source=movies root=1 > "$d/extra-preview.html"
stamp=$(sed -n 's/.*name="stamp" value="\([0-9a-f]*\)".*/\1/p' "$d/extra-preview.html" | head -1)
expect "the second library offers its copy for import" grep -q 'copy.mkv' "$d/extra-preview.html"
send /settings/library/apply source=movies root=1 "stamp=$stamp" pick=0 match-0=603 video-0=0 > "$d/extra-imported.html"
expect "the second copy is stored against its own root" \
  test "$(db 'SELECT root_id, file FROM movie WHERE tmdb = 603')" = '1|Film (2020)/copy.mkv'
expect "a root with a movie cannot be removed" \
  test "$(post /settings/library/roots/remove root=1 | cut -d' ' -f1)" = 409
expect "both copies are unchanged" cmp "$filed" "$extra/Film (2020)/copy.mkv"

expect "no key of TMDB or the indexer, the refused one included, is in a log, an output or the database" \
  sh -c "! grep -rqE '$TMDB_KEY|$wrong_key|$indexer_key' '$WEB_DIR/fusenet.db'* '$WEB_DIR/logs' '$RUN/web.out' '$RUN/web.err'"
finish
