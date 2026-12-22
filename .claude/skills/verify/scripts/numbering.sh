#!/usr/bin/env bash
# Journey: a daily show and an anime, on the real binary (feature: numbering). TVmaze lists a talk
# show, whose episode aired in the evening in America and so on the next day in UTC, and an anime of
# two seasons. The talk show's page says By air date and the anime's By absolute number. A Search of
# each asks the indexer by the day and by the title and the count, and each release is filed under its
# season and number. Another title of the anime finds what its own does not, when a person says so:
#   Late.Desk.2024.01.15...          ->  Late Desk (1996) - S29E48 - Guest 48
#   [Fuse] Star Kitchen - 03 ...     ->  Star Kitchen (2023) - S02E01 - Fish
#   [Fuse] Hoshi no Daidokoro - 04   ->  Star Kitchen (2023) - S02E02 - Tea
# byte for byte as it was posted. The indexer lists the names that must not be taken beside them, at a
# better resolution: the next day, a part of the day, a day that can be read two ways, the OVA, a
# recap (03.5) and a second season that counts from 1 again. Numbering is then set by hand, which
# moves no file and outlives a refresh. Needs:
#   PAYLOAD="desk.mkv:200000 kitchen.mkv:300000 tea.mkv:250000 wrong.mkv:100000" scripts/launch.sh --serve --serve-news --serve-indexer --serve-tvmaze
# Writes evidence/numbering/ in the run directory.
#
# usage: scripts/numbering.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin numbering

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-numbering.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${TVMAZE_PORT:-0}" != 0 ] && [ "${INDEXER_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-indexer --serve-tvmaze" >&2; exit 2; }

d=$RUN/evidence/numbering
mkdir -p "$d/catalog"
config=$WEB_DIR/config.toml
library=$WEB_COMPLETE/series
desk='Late Desk (1996)/Season 29/Late Desk (1996) - S29E48 - Guest 48 [1080p WEB-DL].mkv'
fish='Star Kitchen (2023)/Season 02/Star Kitchen (2023) - S02E01 - Fish [1080p].mkv'

# --- what TVmaze and the indexer list
python3 -I - "$RUN/post.nzb" "$d/catalog" << 'PY'
import json, pathlib, re, sys
post, out = pathlib.Path(sys.argv[1]).read_text(), pathlib.Path(sys.argv[2])
files = re.findall(r"<file .*?</file>", post, re.S)
head, tail = post[: post.index("<file ")], "</nzb>\n"
for name in ("desk.mkv", "kitchen.mkv", "tea.mkv", "wrong.mkv"):
    (out / f"{name}.nzb").write_text(head + next(f for f in files if name in f) + tail)
DAY = 86400
evening = 1705374000  # 2024-01-16 03:00 UTC, the evening of the 15th in America
def episode(season, number, title, at, **more):
    return dict(season=season, number=number, title=title, airstamp=at, **more)
(out / "shows.json").write_text(json.dumps([
    dict(id=501, name="Late Desk", premiered="1996-07-22", tvdb=71256, type="Talk Show", episodes=[
        episode(29, 47, "Guest 47", evening - DAY, airdate="2024-01-14"),
        episode(29, 48, "Guest 48", evening, airdate="2024-01-15"),
        episode(29, 49, "Guest 49", evening + DAY, airdate="2024-01-16")]),
    dict(id=502, name="Star Kitchen", premiered="2023-01-07", tvdb=424536, type="Animation", genres=["Comedy", "Anime"],
         titles=[["Hoshi no Daidokoro", "JP"], "HnD", "Star Kitchen II"], episodes=[
        episode(1, 1, "Rice", evening - 370 * DAY), episode(1, 2, "Soup", evening - 363 * DAY),
        episode(2, 1, "Fish", evening), episode(2, 2, "Tea", evening + 7 * DAY)]),
]))
def release(title, nzb, categories, tvdb, **more):
    return dict(title=title, guid=re.sub(r"[^A-Za-z0-9]+", "-", title), posted=evening + 30 * DAY,
                size=1500000000, nzb=f"{nzb}.nzb", categories=categories, tvdb=tvdb, **more)
tv, anime = [5000, 5040], [5000, 5070]
(out / "releases.json").write_text(json.dumps([
    release("Late.Desk.2024.01.15.Guest.Name.1080p.WEB.h264-FUSE", "desk.mkv", tv, 71256, aired_on="2024-01-15"),
    release("Late.Desk.2024.01.16.Guest.Name.2160p.WEB.h264-FUSE", "wrong.mkv", tv, 71256, aired_on="2024-01-15"),
    release("Late.Desk.2024.01.15.Part.1.2160p.WEB.h264-FUSE", "wrong.mkv", tv, 71256, aired_on="2024-01-15"),
    release("Late.Desk.01.02.2024.2160p.WEB.h264-FUSE", "wrong.mkv", tv, 71256, aired_on="2024-01-15"),
    release("[Fuse] Star Kitchen - 03 (1080p) [ABCD1234]", "kitchen.mkv", anime, 424536),
    release("[Fuse] Hoshi no Daidokoro - 04 (1080p)", "tea.mkv", anime, 424536),
    release("[Fuse] Star Kitchen II - 04 (2160p)", "wrong.mkv", anime, 424536),
    release("[Fuse] Star Kitchen OVA - 03 (2160p)", "wrong.mkv", anime, 424536),
    release("[Fuse] Star Kitchen - 03.5 (2160p)", "wrong.mkv", anime, 424536),
    release("[Fuse] Star Kitchen Second Season - 03 (2160p)", "wrong.mkv", anime, 424536),
]))
PY
expect "the catalogs are made of the posted files" test -s "$d/catalog/releases.json"

fakes=()
trap 'kill "${fakes[@]}" 2> /dev/null' EXIT
"$TVMAZE" --catalog "$d/catalog/shows.json" --requests-file "$d/tvmaze-requests.txt" > "$d/tvmaze.out" 2> "$d/tvmaze.err" &
fakes+=($!)
disown
: > "$d/indexer-requests.txt"
"$INDEXER" --catalog "$d/catalog/releases.json" --api-key "$INDEXER_KEY" --requests-file "$d/indexer-requests.txt" \
  > "$d/indexer.out" 2> "$d/indexer.err" &
fakes+=($!)
disown
wait_until 20 grep -q '^listening ' "$d/tvmaze.out"
wait_until 20 grep -q '^listening ' "$d/indexer.out"
tvmaze=http://$(sed -n 's/^listening //p' "$d/tvmaze.out")
indexer=http://$(sed -n 's/^listening //p' "$d/indexer.out")
sed "s|^url = \"$INDEXER_URL\"|url = \"$indexer\"|; s|^metadata_url = \"$TVMAZE_URL\"|metadata_url = \"$tvmaze\"|" \
  "$config" > "$d/config.edit" && cat "$d/config.edit" > "$config"
rm -f "$d/config.edit"
expect "the settings name them" test "$(reload_web) $(grep -cF -e "$tvmaze" -e "$indexer" "$config")" = '200 2'

password=journey-password-numbering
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
chosen() { page "/series/$1" | grep -o '<select id="show-numbering".*</select>' | sed -n 's/.* selected>\([^<]*\)<.*/\1/p'; }
number_of() { db "SELECT id FROM episode WHERE series = $1 AND season = $2 AND number = $3"; }

# --- the two shows
expect "the talk show is added" test "$(post /series/add/501 resolution=any monitor=none)" = 303
expect "the anime is added" test "$(post /series/add/502 resolution=any monitor=none)" = 303
expect "the talk show is numbered by air date" test "$(chosen 1)" = 'By air date'
expect "the anime is numbered by absolute number" test "$(chosen 2)" = 'By absolute number'

# --- each is searched for, found and filed
expect "a Search of each is taken" \
  test "$(post "/series/1/episode/$(number_of 1 29 48)/search") $(post "/series/2/episode/$(number_of 2 2 1)/search")" = '303 303'
filed() { test "$(db 'SELECT COUNT(*) FROM episode WHERE file IS NOT NULL')" = 2; }
wait_until 180 filed
(cd "$library" && find . -type f ! -path './.fusenet/*' | sed 's|^\./||' | LC_ALL=C sort) > "$d/library.txt"
expect "the library has the two episodes and nothing else" test "$(cat "$d/library.txt")" = "$desk
$fish"
expect "the talk show's is the one of the 15th, as it was posted" cmp -s "$library/$desk" "$RUN/payload/desk.mkv"
expect "the anime's is the third of the count, as it was posted" cmp -s "$library/$fish" "$RUN/payload/kitchen.mkv"
indexer_synced "$indexer" "$d/indexer-requests.txt"
grep '^search ' "$d/indexer-requests.txt" > "$d/searches.txt"
expect "the indexer was asked for the day" grep -qE 'tvdbid=71256&season=2024&ep=01(%2F|/)15' "$d/searches.txt"
expect "and for the title with the count, among anime" grep -qE 't=search&.*q=Star(\+|%20)Kitchen(\+|%20)03' "$d/searches.txt"
expect "two NZBs were fetched, none of the wrong ones" \
  test "$(grep '^download ' "$d/indexer-requests.txt" | cut -d' ' -f2 | LC_ALL=C sort | tr '\n' ' ')" = \
  '-Fuse-Star-Kitchen-03-1080p-ABCD1234- Late-Desk-2024-01-15-Guest-Name-1080p-WEB-h264-FUSE '
page /series/2 > "$d/anime.html"
expect "the anime's page says Have" grep -q 'state--have' "$d/anime.html"

# --- another numbering, by hand
expect "the anime is set to seasons" test "$(post /series/2/numbering numbering=seasons) $(chosen 2)" = '303 By season'
db "SELECT file, file_size FROM episode WHERE file IS NOT NULL" > "$d/files-before.txt"
restart_reads=$(grep -c '^/shows/502' "$d/tvmaze-requests.txt")
expect "the talk show is set to the count, which reads it again" test "$(post /series/1/numbering numbering=absolute)" = 303
read_again() { test "$(grep -cE '^/shows/501' "$d/tvmaze-requests.txt")" -gt 3; }
wait_until 60 read_again
kept() { test "$(db 'SELECT numbering FROM series WHERE id = 1 AND refreshed IS NOT NULL')" = absolute; }
wait_until 60 kept
expect "the choice outlives what TVmaze says" test "$(chosen 1)" = 'By absolute number'
expect "the other show was not read for it" test "$(grep -c '^/shows/502' "$d/tvmaze-requests.txt")" = "$restart_reads"
db "SELECT file, file_size FROM episode WHERE file IS NOT NULL" > "$d/files-after.txt"
expect "every file stays as it was recorded" cmp -s "$d/files-before.txt" "$d/files-after.txt"
expect "and where it was" sh -c "cmp -s '$library/$desk' '$RUN/payload/desk.mkv' && cmp -s '$library/$fish' '$RUN/payload/kitchen.mkv'"
expect "a numbering that is none is refused" test "$(post /series/1/numbering numbering=anime)" = 400

# --- the anime's other titles
expect "the anime is counted again" test "$(post /series/2/numbering numbering=absolute) $(chosen 2)" = '303 By absolute number'
others() { page /series/2 | tr -d '\n' | sed 's/.*<div id="title-list">//; s/<\/div>.*//' | grep -oE '<td class="col-(title|match)"[^>]*>[^<]*' | sed 's/.*>//' | paste -sd'|'; }
expect "its page lists what TVmaze calls it, and when each counts" \
  test "$(others)" = 'Hoshi no Daidokoro|Always|HnD|With ID|Star Kitchen II|Never'
expect "its own title found the first, so no other was asked by" sh -c "! grep -q Hoshi '$d/searches.txt'"
hoshi=$(db "SELECT id FROM series_title WHERE series = 2 AND title = 'Hoshi no Daidokoro'")
expect "a person takes the Japanese one away" test "$(post "/series/2/title/$hoshi/remove")" = 303
expect "and it is gone" test "$(others)" = 'HnD|With ID|Star Kitchen II|Never'
tea=$(number_of 2 2 2)
over() { test "$(db "SELECT COUNT(*) FROM series_search WHERE episode = $tea AND finished IS NOT NULL")" = "$1"; }
expect "a Search of the fourth is taken" test "$(post "/series/2/episode/$tea/search")" = 303
wait_until 60 over 1
expect "it finds nothing" test "$(db "SELECT grabbed FROM series_search WHERE episode = $tea")" = 0
expect "a person adds it again" test "$(post /series/2/title title='Hoshi no Daidokoro')" = 303
expect "another Search is taken" test "$(post "/series/2/episode/$tea/search")" = 303
third() { test "$(db 'SELECT COUNT(*) FROM episode WHERE file IS NOT NULL')" = 3; }
wait_until 180 third
expect "the fourth is filed under the show's own title, as it was posted" \
  cmp -s "$library/Star Kitchen (2023)/Season 02/Star Kitchen (2023) - S02E02 - Tea [1080p].mkv" "$RUN/payload/tea.mkv"
indexer_synced "$indexer" "$d/indexer-requests.txt"
grep '^search ' "$d/indexer-requests.txt" | grep -oE 'q=[^& ]*' > "$d/asked-by.txt"
expect "the indexer was asked by its own title first, and by the other only then" \
  test "$(tail -2 "$d/asked-by.txt" | tr '+' ' ' | sed 's/%20/ /g' | paste -sd'|')" = 'q=Star Kitchen 04|q=Hoshi no Daidokoro 04'

finish
