#!/usr/bin/env bash
# Journey: a movie does what a show does, on the real binary (feature: movies). Film is added at 1080p
# with "Accept lower until it is found" ticked on its row of the search. The indexer lists a 720p
# release alone, which is filed at once, and a phone is told that the movie is ready. Then it lists a
# 1080p one: the library has the 1080p file, the 720p one is whole in <library>/.fusenet/replaced/, and
# nobody is told. Another 1080p release replaces nothing until the person presses Replace: the release
# the file came from is blocked, the other is fetched and filed, the first 1080p file is in replaced/
# too, and the phone is told. Each file is compared byte for byte with the one that was posted, and
# three NZBs are fetched in all. History links the jobs to the movie, and the feed that Upcoming's
# Copy calendar link gives has the day Film Returns came to cinemas. Everything a phone is told goes to the
# fake Pushover. Needs:
#   PAYLOAD="a.720p.mkv:200000 b.1080p.mkv:300000 c.1080p.mkv:310000" scripts/launch.sh --serve --serve-news --serve-tmdb --serve-pushover
# The journey starts its own indexers. Writes evidence/movie-upgrades/ in the run directory.
#
# usage: scripts/movie-upgrades.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin movie-upgrades

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-movie-upgrades.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${TMDB_PORT:-0}" != 0 ] && [ "${PUSHOVER_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-tmdb --serve-pushover" >&2; exit 2; }

d=$RUN/evidence/movie-upgrades
mkdir -p "$d/catalog"
config=$WEB_DIR/config.toml
library=$WEB_COMPLETE/films
site=https://fusenet.example
sd='Film (2020)/Film (2020) [720p WEB-DL].mkv'
hd='Film (2020)/Film (2020) [1080p WEB-DL].mkv'
hd2='Film (2020)/Film (2020) (2) [1080p WEB-DL].mkv'
indexer_key=verify-movie-upgrades-key-0123456789ab

# --- three catalogs, each with one release more than the one before
python3 -I - "$RUN/post.nzb" "$d/catalog" << 'PY'
import json, pathlib, re, sys
post, out = pathlib.Path(sys.argv[1]).read_text(), pathlib.Path(sys.argv[2])
files = re.findall(r"<file .*?</file>", post, re.S)
head, tail = post[: post.index("<file ")], "</nzb>\n"
releases = []
for name, title in [
    ("a.720p.mkv", "Film.2020.720p.WEB-DL.H264-ONE"),
    ("b.1080p.mkv", "Film.2020.1080p.WEB-DL.H264-TWO"),
    ("c.1080p.mkv", "Film.2020.1080p.WEB-DL.H264-THREE"),
]:
    (out / f"{name}.nzb").write_text(head + next(f for f in files if name in f) + tail)
    releases.append({"title": title, "guid": name, "posted": 1700000000, "size": 8000000000,
                     "nzb": f"{name}.nzb", "tmdb": 603, "categories": [2000]})
    (out / f"{len(releases)}.json").write_text(json.dumps(releases))
PY
expect "the catalogs are made of the posted files" test -s "$d/catalog/3.json"

[ -x "$INDEXER" ] || (cd "$ROOT" && cargo build -q -p fusenet-testserver --example serve-indexer)
indexers=()
trap 'kill "${indexers[@]}" 2> /dev/null' EXIT
now_at=http://127.0.0.1:1
{
  echo
  echo "[[indexer]]"
  echo "id = 3"
  echo "name = \"Fake\""
  echo "url = \"$now_at\""
  echo "api_key = \"$indexer_key\""
  echo "allow_private = true"
} >> "$config"
# lists N: the indexer of the settings lists the first N releases from now on.
lists() {
  : > "$d/requests-$1.txt"
  "$INDEXER" --catalog "$d/catalog/$1.json" --api-key "$indexer_key" --requests-file "$d/requests-$1.txt" \
    > "$d/indexer-$1.out" 2> "$d/indexer-$1.err" &
  indexers+=($!)
  disown
  wait_until 20 grep -q '^listening ' "$d/indexer-$1.out" || return 1
  local url
  url=http://$(sed -n 's/^listening //p' "$d/indexer-$1.out")
  sed "s|^url = \"$now_at\"|url = \"$url\"|" "$config" > "$d/config.edit" && cat "$d/config.edit" > "$config"
  rm -f "$d/config.edit"
  now_at=$url
  [ "$(reload_web)" = 200 ]
}
# fetched: the releases whose NZB was fetched, by guid, over all the indexers.
fetched() { cat "$d"/requests-*.txt | grep '^download ' | cut -d' ' -f2 | LC_ALL=C sort | tr '\n' ' '; }

awk -v line="public_url = \"$site\"" '{ print } $0 == "[web]" { print line }' "$config" > "$config.edit" && cat "$config.edit" > "$config"
rm -f "$config.edit"
password=journey-password-movie-upgrades
printf '%s\n' "$password" | "$FUSENET" auth set-password --config "$config" > "$d/set-password.txt" 2>&1
session=$(curl -si -m 20 -H "Origin: $WEB_URL" --data-urlencode "password=$password" "$WEB_URL/login" |
  sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
expect "a session signs in" test -n "$session"
page() { curl -s -m 30 -b "fusenet_session=$session" "$WEB_URL$1"; }
token() { page /settings/movies | sed -n 's/.*name="csrf" value="\([0-9a-f]*\)".*/\1/p' | head -1; }
post() { # PATH field=value...: a form post of the browser's; prints its status
  local path=$1 args=() field
  shift
  for field in "$@"; do args+=(--data-urlencode "$field"); done
  curl -s -m 60 -o /dev/null -w '%{http_code}' -b "fusenet_session=$session" -H "Origin: $WEB_URL" \
    --data-urlencode "csrf=$(token)" ${args[@]+"${args[@]}"} "$WEB_URL$path"
}
tree_of() { (cd "$library" && find . -type f ! -path './.fusenet/*' | sed 's|^\./||' | LC_ALL=C sort); }
has() { test "$(db 'SELECT file FROM movie WHERE tmdb = 603')" = "$1"; }
gone() { test "$(db 'SELECT COUNT(*) FROM replaced_file WHERE moved IS NOT NULL')" = "$1"; }
# told N: the phone was told N times that Film is ready.
told() { test "$(jq -c 'select(.title == "Film (2020)" and .message == "The movie is ready")' "$PUSHOVER_MESSAGES" | wc -l)" = "$1"; }

# --- a phone that wants to know of movies, the key, and a film at 1080p or lower
expect "a phone is added that is told of movies" \
  test "$(post /settings/notifications/add name=Phone "user_key=$PUSHOVER_USER" "app_token=$PUSHOVER_TOKEN" movie=on)" = 303
expect "the key of TMDB is saved" \
  test "$(post /settings/movies/save "api_key=$TMDB_KEY" region=US category=films dir=films was_dir=films was_api_key= then=)" = 303
expect "the indexer lists a 720p release alone" lists 1
page "/movies/add?q=film" > "$d/add-results.html"
expect "the row of the search has the tick, off" \
  grep -q 'name="upgrade" value="1" form="add-603"> Accept lower until it is found<' "$d/add-results.html"
expect "the movie is added at 1080p with the tick" test "$(post /movies/add/603 resolution=1080p upgrade=1)" = 303
expect "and is stored so" test "$(db 'SELECT resolution, upgrade FROM movie')" = '1080p|1'

# --- 720p first, though 1080p is wanted
wait_until 180 has "$sd"
expect "the 720p file is in the library, as it was posted" cmp -s "$library/$sd" "$RUN/payload/a.720p.mkv"
wait_until 90 told 1
jq -c 'select(.title == "Film (2020)")' "$PUSHOVER_MESSAGES" > "$d/told-ready.json"
expect "the phone is told that the movie is ready, with a link to it" \
  jq -e -s --arg site "$site" 'length == 1 and .[0].url == ($site + "/movies/1")' "$d/told-ready.json"

# --- 1080p replaces it
expect "the indexer lists a 1080p release too" lists 2
expect "the movie is searched for again" test "$(post /movies/1/search)" = 303
wait_until 180 has "$hd"
wait_until 60 gone 1
tree_of > "$d/library-1080p.txt"
expect "the library has the 1080p file and no other" test "$(cat "$d/library-1080p.txt")" = "$hd"
expect "it is as it was posted" cmp -s "$library/$hd" "$RUN/payload/b.1080p.mkv"
expect "the 720p file is whole in replaced/" cmp -s "$library/.fusenet/replaced/1/${sd##*/}" "$RUN/payload/a.720p.mkv"

# --- another 1080p release replaces nothing by itself, and Replace takes it
expect "the indexer lists another 1080p release" lists 3
page /movies/1 > "$d/movie-before.html"
expect "the Details of the movie have Replace" grep -q '/movies/1/replace' "$d/movie-before.html"
expect "Replace is asked for" test "$(post /movies/1/replace)" = 303
expect "pressed again it is one ask" test "$(post /movies/1/replace | grep -cE '303|409') $(db "SELECT COUNT(*) FROM movie_block")" = '1 1'
expect "the release the file came from is blocked" \
  test "$(db 'SELECT title, reason FROM movie_block')" = 'Film.2020.1080p.WEB-DL.H264-TWO|replaced'
wait_until 180 has "$hd2"
wait_until 60 gone 2
tree_of > "$d/library-replaced.txt"
expect "the library has the other file and no other" test "$(cat "$d/library-replaced.txt")" = "$hd2"
expect "it is as it was posted" cmp -s "$library/$hd2" "$RUN/payload/c.1080p.mkv"
expect "the one it replaced is whole in replaced/" cmp -s "$library/.fusenet/replaced/2/${hd##*/}" "$RUN/payload/b.1080p.mkv"
expect "and so is the first still" cmp -s "$library/.fusenet/replaced/1/${sd##*/}" "$RUN/payload/a.720p.mkv"
wait_until 90 told 2
cp "$PUSHOVER_MESSAGES" "$d/messages.json"
expect "the phone is told of the replacement, and was not of the upgrade" told 2
expect "two events were written in all" test "$(db "SELECT COUNT(*) FROM notice_event WHERE topic = 'movie:1'")" = 2

# --- and nothing more is fetched
expect "a film that is as wanted has no Search" test "$(post /movies/1/search)" = 404
indexer_synced "$now_at" "$d/requests-3.txt"
expect "three NZBs were fetched in all, each once" test "$(fetched)" = 'a.720p.mkv b.1080p.mkv c.1080p.mkv '
expect "every grab is settled and none blocked its release" \
  test "$(db "SELECT COUNT(*), SUM(settled IS NOT NULL), SUM(outcome = 'imported') FROM movie_grab")" = '3|3|3'

# --- the jobs lead to the movie, and its release to a calendar
page /history > "$d/history.html"
expect "each of the three jobs in History links to the movie" \
  test "$(grep -o 'data-f="category" href="/movies/1" title="Film">films<' "$d/history.html" | wc -l)" = 6
expect "Film Returns is added" test "$(post /movies/add/604)" = 303
page /movies/upcoming > "$d/upcoming.html"
link=$(sed -n 's|.*aria-hidden="true">\(http[^<]*/calendar.ics?key=[0-9a-f]*\)<.*|\1|p' "$d/upcoming.html")
expect "Upcoming has Copy calendar link, at the address a phone uses" \
  sh -c "case '$link' in '$site'/calendar.ics\?key=*) ;; *) exit 1 ;; esac"
curl -s -m 30 "$WEB_URL${link#"$site"}" > "$d/calendar.ics"
expect "the calendar it gives has the day Film Returns came to cinemas" \
  sh -c "grep -q 'UID:tmdb-604-cinemas@fusenet' '$d/calendar.ics'"

expect "no key is in a log, an output or the database" \
  sh -c "! grep -rqF -e '$TMDB_KEY' -e '$indexer_key' -e '$PUSHOVER_TOKEN' -e '$PUSHOVER_USER' '$WEB_DIR/logs' '$RUN/web.out' '$RUN/web.err' '$WEB_DIR/fusenet.db'*"
finish
