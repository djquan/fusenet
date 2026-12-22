#!/usr/bin/env bash
# Journey: a file gives way to a better one, and a person replaces a bad one, on the real binary
# (feature: upgrades). The show is wanted at 1080p with "Accept lower until it is found". The indexer
# lists a 720p release alone, which is filed at once. Then it lists a 1080p one: a Search takes it, the
# library has the 1080p file and the 720p one is whole in <library>/.fusenet/replaced/. Then it lists
# another 1080p release, which replaces nothing until the person presses Replace: the release the file
# came from is blocked, the other is fetched and filed, and the first 1080p file is in replaced/ too.
# Each file is compared byte for byte with the one that was posted, and three NZBs are fetched in all.
# Needs:
#   PAYLOAD="a.720p.mkv:200000 b.1080p.mkv:300000 c.1080p.mkv:310000" scripts/launch.sh --serve --serve-news --serve-indexer --serve-tvmaze
# Writes evidence/upgrades/ in the run directory.
#
# usage: scripts/upgrades.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin upgrades

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-upgrades.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${TVMAZE_PORT:-0}" != 0 ] && [ "${INDEXER_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-indexer --serve-tvmaze" >&2; exit 2; }

d=$RUN/evidence/upgrades
mkdir -p "$d/catalog"
config=$WEB_DIR/config.toml
library=$WEB_COMPLETE/series
season='Show (2013)/Season 01'
sd="$season/Show (2013) - S01E01 - Episode 1 [720p WEB-DL].mkv"
hd="$season/Show (2013) - S01E01 - Episode 1 [1080p WEB-DL].mkv"
hd2="$season/Show (2013) - S01E01 - Episode 1 (2) [1080p WEB-DL].mkv"

# --- three catalogs, each with one release more than the one before
python3 -I - "$RUN/post.nzb" "$d/catalog" << 'PY'
import json, pathlib, re, sys
post, out = pathlib.Path(sys.argv[1]).read_text(), pathlib.Path(sys.argv[2])
files = re.findall(r"<file .*?</file>", post, re.S)
head, tail = post[: post.index("<file ")], "</nzb>\n"
releases = []
for name, title in [
    ("a.720p.mkv", "Show.S01E01.720p.WEB.h264-ONE"),
    ("b.1080p.mkv", "Show.S01E01.1080p.WEB.h264-TWO"),
    ("c.1080p.mkv", "Show.S01E01.1080p.WEB.h264-THREE"),
]:
    (out / f"{name}.nzb").write_text(head + next(f for f in files if name in f) + tail)
    releases.append({"title": title, "guid": name, "posted": 1700000000, "size": 1500000000,
                     "nzb": f"{name}.nzb", "tvdb": 81189, "season": 1, "episode": 1, "categories": [5000, 5040]})
    (out / f"{len(releases)}.json").write_text(json.dumps(releases))
PY
expect "the catalogs are made of the posted files" test -s "$d/catalog/3.json"

indexers=()
trap 'kill "${indexers[@]}" 2> /dev/null' EXIT
now_at=$INDEXER_URL
# lists N: the indexer of the settings lists the first N releases from now on.
lists() {
  : > "$d/requests-$1.txt"
  "$INDEXER" --catalog "$d/catalog/$1.json" --api-key "$INDEXER_KEY" --requests-file "$d/requests-$1.txt" \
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

password=journey-password-upgrades
printf '%s\n' "$password" | "$FUSENET" auth set-password --config "$config" > "$d/set-password.txt" 2>&1
session=$(curl -si -m 20 -H "Origin: $WEB_URL" --data-urlencode "password=$password" "$WEB_URL/login" |
  sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
expect "a session signs in" test -n "$session"
page() { curl -s -m 30 -b "fusenet_session=$session" "$WEB_URL$1"; }
token() { page /settings/series | sed -n 's/.*name="csrf" value="\([0-9a-f]*\)".*/\1/p' | head -1; }
post() { # PATH field=value...: a form post of the browser's; prints its status
  local path=$1 args=() field
  shift
  for field in "$@"; do args+=(--data-urlencode "$field"); done
  curl -s -m 60 -o /dev/null -w '%{http_code}' -b "fusenet_session=$session" -H "Origin: $WEB_URL" \
    --data-urlencode "csrf=$(token)" ${args[@]+"${args[@]}"} "$WEB_URL$path"
}
tree_of() { (cd "$library" && find . -type f ! -path './.fusenet/*' | sed 's|^\./||' | LC_ALL=C sort); }
searched() { test "$(db 'SELECT COUNT(*) FROM series_search WHERE finished IS NULL')" = 0; }
row() { page /series/1 | tr '\n' ' ' | grep -o 'id="episode-1".*' | sed 's|</tr>.*||'; }

# --- 720p first, though 1080p is wanted
expect "the indexer lists a 720p release alone" lists 1
expect "the show is added at 1080p with nothing monitored" test "$(post /series/add/1001 resolution=1080p monitor=none)" = 303
expect "Accept lower until it is found is off" test "$(db 'SELECT upgrade FROM series')" = 0
expect "it is ticked" test "$(post /series/1/resolution resolution=1080p upgrade=1) $(db 'SELECT resolution, upgrade FROM series')" = '303 1080p|1'
page /series/1 > "$d/show-ticked.html"
expect "the page shows the tick" grep -q 'name="upgrade" value="1" autocomplete="off" checked> Accept lower until it is found<' "$d/show-ticked.html"
expect "season 1 is monitored and searched for" test "$(post /series/1/season/1/monitor) $(post /series/1/season/1/search)" = '303 303'
wait_until 180 test -f "$library/$sd"
expect "the 720p file is in the library, as it was posted" cmp -s "$library/$sd" "$RUN/payload/a.720p.mkv"
has() { test "$(db "SELECT file FROM episode WHERE number = 1")" = "$1"; }
wait_until 60 has "$sd"

# --- 1080p replaces it
expect "the indexer lists a 1080p release too" lists 2
expect "the season is searched for again" test "$(post /series/1/season/1/search)" = 303
wait_until 180 has "$hd"
gone() { test "$(db 'SELECT COUNT(*) FROM replaced_file WHERE moved IS NOT NULL')" = "$1"; }
wait_until 60 gone 1
tree_of > "$d/library-1080p.txt"
expect "the library has the 1080p file and no other" test "$(cat "$d/library-1080p.txt")" = "$hd"
expect "it is as it was posted" cmp -s "$library/$hd" "$RUN/payload/b.1080p.mkv"
expect "the 720p file is whole in replaced/" cmp -s "$library/.fusenet/replaced/1/${sd##*/}" "$RUN/payload/a.720p.mkv"

# --- another 1080p release replaces nothing by itself
expect "the indexer lists another 1080p release" lists 3
expect "a search of the season grabs nothing" test "$(post /series/1/season/1/search)" = 303
wait_until 60 searched
expect "two releases were grabbed so far" test "$(db 'SELECT COUNT(*) FROM series_grab')" = 2

# --- Replace
row > "$d/row-before.html"
expect "the Details of the episode have Replace" grep -q '/series/1/episode/1/replace' "$d/row-before.html"
expect "Replace is asked for" test "$(post /series/1/episode/1/replace)" = 303
expect "pressed again it is one ask" test "$(post /series/1/episode/1/replace | grep -cE '303|409') $(db "SELECT COUNT(*) FROM series_block")" = '1 1'
expect "the release the file came from is blocked" \
  test "$(db 'SELECT title, reason FROM series_block')" = 'Show.S01E01.1080p.WEB.h264-TWO|replaced'
wait_until 180 has "$hd2"
wait_until 60 gone 2
tree_of > "$d/library-replaced.txt"
expect "the library has the other file and no other" test "$(cat "$d/library-replaced.txt")" = "$hd2"
expect "it is as it was posted" cmp -s "$library/$hd2" "$RUN/payload/c.1080p.mkv"
expect "the one it replaced is whole in replaced/" cmp -s "$library/.fusenet/replaced/2/${hd##*/}" "$RUN/payload/b.1080p.mkv"
expect "and so is the first still" cmp -s "$library/.fusenet/replaced/1/${sd##*/}" "$RUN/payload/a.720p.mkv"
row > "$d/row-after.html"
expect "the row says Have at 1080p and nothing of a replacement" \
  sh -c "grep -q 'state--have' '$d/row-after.html' && grep -q '>1080p<' '$d/row-after.html' && ! grep -q 'state-next' '$d/row-after.html'"

# --- and nothing more is fetched
expect "a last search of the season grabs nothing" test "$(post /series/1/season/1/search)" = 303
wait_until 60 searched
indexer_synced "$now_at" "$d/requests-3.txt"
expect "three NZBs were fetched in all, each once" test "$(fetched)" = 'a.720p.mkv b.1080p.mkv c.1080p.mkv '
expect "every grab is settled and none blocked its release" \
  test "$(db "SELECT COUNT(*), SUM(settled IS NOT NULL), SUM(outcome = 'imported') FROM series_grab")" = '3|3|3'

finish
