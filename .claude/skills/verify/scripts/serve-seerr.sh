#!/usr/bin/env bash
# Journey: the real Seerr asks fusenet for films and shows (feature: serve-seerr). Seerr runs in Docker from
# the image below, pinned by digest, in a container that has no network at all: it reaches fusenet, a fake
# TMDB and, in its own container, a small Sonarr and Plex that it knew before (scripts/seerr/rig.sh).
# Everything is asked of Seerr by its own API, with the requests that its pages send:
#   - Seerr tests fusenet as a Sonarr and as a Radarr, and saves both beside the old Sonarr as the defaults;
#   - a film is requested while fusenet has no key to TMDB: the request is failed in Seerr. With the key,
#     Retry takes it, and the film is watched in fusenet at the quality that Seerr was given;
#   - seasons 1 and 2 of a show of three are requested: they are watched and season 3 is not;
#   - while fusenet downloads, Seerr shows the size and what is left of each;
#   - when fusenet has filed them, Seerr's scans say that the film and the two seasons are available, and
#     its requests are completed; a request of season 3 then brings that season alone;
#   - Delete of the film and of the show in Seerr, "with its files": fusenet stops watching them, and every
#     file is where it was; requested again, they are available with nothing fetched;
#   - what became of the shows of the old Sonarr: nothing while fusenet is beside it, and once fusenet
#     replaces it, a wanted one is declined and one that Plex has not is called deleted.
# A machine with no Docker, or that cannot pull the image, says SKIP.
#
# Pinned image: Seerr 3.5.2 (18a90b4e), ghcr.io/seerr-team/seerr@sha256:aadee014...16549be2
# Needs:
#   PAYLOAD="film.mkv:3000000 one.mkv:200000 two.mkv:210000 three.mkv:220000 four.mkv:230000" scripts/launch.sh --serve --serve-news --serve-indexer --serve-tvmaze --serve-tmdb
# The journey starts an indexer, a TVmaze and a TMDB of its own, removes its containers and Seerr's data
# when it ends, and keeps evidence/serve-seerr/: result.txt, what Seerr answered at each step (*.json),
# seerr.log, neighbours.log and the paths Seerr asked TMDB for.
#
# usage: scripts/serve-seerr.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
. "$here/seerr/rig.sh"
begin serve-seerr

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-seerr.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${TVMAZE_PORT:-0}" != 0 ] && [ "${TMDB_PORT:-0}" != 0 ] && [ "${INDEXER_PORT:-0}" != 0 ] ||
  { echo "launch with --serve --serve-news --serve-indexer --serve-tvmaze --serve-tmdb" >&2; exit 2; }

d=$RUN/evidence/serve-seerr
mkdir -p "$d/catalog"
config=$WEB_DIR/config.toml

if ! find_docker; then
  echo "SKIP  there is no Docker to run Seerr in (docker info fails, and so does sudo -n docker info)" | tee -a "$RESULT"
  finish
fi
if ! dk image inspect "$IMAGE_SEERR" > /dev/null 2>&1 && ! dk pull -q "$IMAGE_SEERR" > "$d/pull.txt" 2>&1; then
  echo "SKIP  the image $IMAGE_SEERR is not here and cannot be pulled: $(tail -1 "$d/pull.txt")" | tee -a "$RESULT"
  finish
fi

fakes=()
stop_all() {
  seerr_stop "$d"
  [ ${#fakes[@]} -eq 0 ] || kill "${fakes[@]}" 2> /dev/null
}
trap stop_all EXIT

# --- what TVmaze, TMDB, the indexer and the old Sonarr know
mkdir -p "$SEERR_DIR"
python3 -I - "$RUN/post.nzb" "$d/catalog" "$SEERR_DIR/neighbours.json" << 'PY'
import json, pathlib, re, sys
post, out, neighbours = pathlib.Path(sys.argv[1]).read_text(), pathlib.Path(sys.argv[2]), pathlib.Path(sys.argv[3])
files = re.findall(r"<file .*?</file>", post, re.S)
head, tail = post[: post.index("<file ")], "</nzb>\n"
def release(title, name, categories, **ids):
    (out / f"{name}.nzb").write_text(head + next(f for f in files if name in f) + tail)
    return dict(title=title, guid=title, posted=1700000000, size=1500000000, nzb=f"{name}.nzb", categories=categories, **ids)
def episode(season, number, name):
    return release(f"Show.S{season:02}E{number:02}.1080p.WEB.h264-FUSE", name, [5000, 5040], tvdb=81189, season=season, episode=number)
(out / "releases.json").write_text(json.dumps([
    release("Film.2020.1080p.WEB-DL.H264-FUSE", "film.mkv", [2000, 2040], tmdb=603),
    episode(1, 1, "one.mkv"), episode(1, 2, "two.mkv"), episode(2, 1, "three.mkv"), episode(3, 1, "four.mkv")]))
YEAR = 365 * 86400
start = 1379980800
(out / "tvmaze.json").write_text(json.dumps([dict(id=1001, name="Show", premiered="2013-09-24", tvdb=81189, episodes=[
    dict(season=1, number=1, title="One", airstamp=start), dict(season=1, number=2, title="Two", airstamp=start + 604800),
    dict(season=2, number=1, title="Three", airstamp=start + YEAR), dict(season=3, number=1, title="Four", airstamp=start + 2 * YEAR)])]))
old = [dict(id=1, tvdb=71001, tmdb=2001, title="Kept", files=2),
       dict(id=2, tvdb=71002, tmdb=2002, title="Watched", files=2, plex=True),
       dict(id=3, tvdb=71003, tmdb=2003, title="Wanted", files=0)]
neighbours.write_text(json.dumps([dict(season=1, episodes=2, **show) for show in old]))
def season(number, episodes, day):
    return dict(number=number, episodes=episodes, first_day=day)
(out / "tmdb-shows.json").write_text(json.dumps(
    [dict(id=1396, name="Show", first_air_date="2013-09-24", tvdb=81189,
          seasons=[season(1, 2, "2013-09-24"), season(2, 1, "2014-09-24"), season(3, 1, "2015-09-24")])]
    + [dict(id=s["tmdb"], name=s["title"], first_air_date="2015-01-01", tvdb=s["tvdb"], seasons=[season(1, 2, "2015-01-01")]) for s in old]))
PY
expect "the catalogs are made of the posted files" test -s "$d/catalog/tmdb-shows.json"

start_fake() { # NAME PROGRAM ARGS...: starts a fake on a port of its own, and sets PORT_OF_NAME
  local name=$1
  shift
  "$@" > "$d/$name.out" 2> "$d/$name.err" &
  fakes+=($!)
  disown
  wait_until 20 grep -q '^listening ' "$d/$name.out" && eval "PORT_OF_$name=$(sed -n 's/^listening .*:\([0-9]*\)$/\1/p' "$d/$name.out")"
}
expect "a TVmaze has the show" start_fake tvmaze "$TVMAZE" --catalog "$d/catalog/tvmaze.json"
: > "$d/indexer-requests.txt"
expect "an indexer has a release of each" \
  start_fake indexer "$INDEXER" --catalog "$d/catalog/releases.json" --api-key "$INDEXER_KEY" --requests-file "$d/indexer-requests.txt"
expect "a TMDB takes the key that is built into Seerr" \
  start_fake tmdb "$TMDB" --catalog "$RUN/tmdb.json" --shows "$d/catalog/tmdb-shows.json" --api-key "$(seerr_tmdb_key)" --requests-file "$d/tmdb-requests.txt"
edit_config() { sed "$1" "$config" > "$d/config.edit" && cat "$d/config.edit" > "$config"; rm -f "$d/config.edit"; }
edit_config "s|^url = \"$INDEXER_URL\"|url = \"http://127.0.0.1:$PORT_OF_indexer\"|; /^grab_limit/d
  s|^metadata_url = \"$TVMAZE_URL\"|metadata_url = \"http://127.0.0.1:$PORT_OF_tvmaze\"|"
expect "fusenet reads its settings with them" test "$(reload_web)" = 200

# --- Seerr, past its setup, with the old Sonarr as its default
start_seerr() { seerr_start "$PORT_OF_tmdb" "$WEB_PORT" > "$d/start.txt" 2>&1; }
expect "Seerr starts, and its API answers its administrator" start_seerr
[ "$FAILED" = 0 ] || finish
expect "it is Seerr 3.5.2" test "$(seerr GET /status | jq -r .version)" = 3.5.2
expect "its container has no network but a loopback, so nothing outside is asked" \
  test "$(dk exec "$SEERR" ls /sys/class/net)" = lo
full=$(web_key)

server() { # KIND NAME HOST PORT BASE PROFILE_ID PROFILE FOLDER: what the page of a server sends to save it
  jq -nc --arg kind "$1" --arg name "$2" --arg host "$3" --argjson port "$4" --arg base "$5" --argjson id "$6" --arg profile "$7" \
    --arg folder "$8" --arg key "$full" '
    {name: $name, hostname: $host, port: $port, apiKey: $key, useSsl: false, baseUrl: $base, activeProfileId: $id,
     activeProfileName: $profile, activeDirectory: $folder, tags: [], is4k: false, isDefault: true, syncEnabled: true,
     preventSearch: false, tagRequests: true}
    + if $kind == "sonarr" then {seriesType: "standard", animeSeriesType: "anime", animeTags: [], enableSeasonFolders: true, monitorNewItems: "all"}
      else {minimumAvailability: "released"} end'
}
details() { seerr GET "/$1/$2"; } # tv|movie TMDB_ID: what the page of a title is made of
# info KIND TMDB_ID JQ: a value of what Seerr knows of a title: its status, requests and downloads.
info() { details "$1" "$2" | jq -rc ".mediaInfo | $3"; }
info_is() { [ "$(info "$1" "$2" "$3")" = "$4" ]; }
# statuses: Seerr's numbers. A title: 1 unknown, 3 processing, 4 partly available, 5 available, 7 deleted.
# A request: 2 approved, 3 declined, 4 failed, 5 completed.
SEASONS='[.seasons | sort_by(.seasonNumber)[] | "\(.seasonNumber):\(.status)"] | join(" ")'
request() { seerr POST /request "$1"; }

expect "the old Sonarr is saved in Seerr" \
  test "$(seerr_code POST /settings/sonarr "$(server sonarr Sonarr sonarr 8989 '' 1 Any /tv)")" = 201
expect "a show of it is requested" \
  test "$(request '{"mediaId": 2003, "tvdbId": 71003, "mediaType": "tv", "is4k": false, "seasons": [1]}' | jq .status)" = 2
expect "Seerr scans the old Sonarr and the Plex" seerr_job sonarr-scan plex-full-scan availability-sync
neighbours() { # what Seerr says of the old Sonarr's shows: "Title status requests"
  local id
  for id in 2001 2002 2003; do details tv "$id" | jq -r '"\(.name) \(.mediaInfo.status) \([.mediaInfo.requests[].status] | join(","))"'; done
}
neighbours > "$d/neighbours-alone.txt"
expect "two of its shows are available, one of them in Plex, and one is wanted" \
  test "$(cat "$d/neighbours-alone.txt")" = "$(printf 'Kept 5 \nWatched 5 \nWanted 3 2')"

# --- fusenet as a Sonarr and as a Radarr
arr_test() { # sonarr|radarr KEY: the Test of the page of a server
  seerr POST "/settings/$1/test" "$(jq -nc --arg key "$2" --arg base "/$1" '{hostname: "fusenet", port: 6789, apiKey: $key, useSsl: false, baseUrl: $base}')"
}
expect "Seerr's Test fails with a wrong key" \
  test "$(arr_test sonarr wrong | jq -r .message)" = 'Failed to connect to Sonarr'
expect "and with the feed key, which opens no app's door" \
  test "$(arr_test sonarr "$(feed_key)" | jq -r .message)" = 'Failed to connect to Sonarr'
for kind in sonarr radarr; do
  arr_test "$kind" "$full" > "$d/test-$kind.json"
  expect "Seerr's Test of fusenet as a $kind passes, with its URL base" test "$(jq -r .urlBase "$d/test-$kind.json")" = "/$kind"
  expect "it offers a profile of 1080p and one folder" \
    jq -e '(.profiles | map(select(.name == "1080p")) | length > 0) and (.rootFolders | length == 1)' "$d/test-$kind.json"
  profile=$(jq -c 'first(.profiles[] | select(.name == "1080p"))' "$d/test-$kind.json")
  expect "Seerr saves fusenet as its default $kind" \
    test "$(seerr_code POST "/settings/$kind" "$(server "$kind" fusenet fusenet 6789 "/$kind" "$(jq .id <<< "$profile")" \
      "$(jq -r .name <<< "$profile")" "$(jq -r '.rootFolders[0].path' "$d/test-$kind.json")")")" = 201
done
shows_folder=$(jq -r '.rootFolders[0].path' "$d/test-sonarr.json")
films_folder=$(jq -r '.rootFolders[0].path' "$d/test-radarr.json")
expect "the request form lists fusenet's profiles and folder" \
  test "$(seerr GET /service/sonarr/1 | jq -r '.rootFolders[0].path') $(seerr GET /service/radarr/0 | jq -r '.rootFolders[0].path')" = "$shows_folder $films_folder"

# --- a request that fusenet cannot take is failed in Seerr
request '{"mediaId": 603, "mediaType": "movie", "is4k": false}' > "$d/request-film.json"
expect "Seerr takes a request of the film" test "$(jq .media.tmdbId "$d/request-film.json")" = 603
film_request=$(jq .id "$d/request-film.json")
request_is() { [ "$(seerr GET "/request/$1" | jq .status)" = "$2" ]; }
expect "fusenet has no key to TMDB, so the request is failed in Seerr" wait_until 30 request_is "$film_request" 4
expect "Seerr's log has fusenet's own sentence, which names the key" \
  sh -c "'${docker_cmd[0]}' ${docker_cmd[*]:1} logs $SEERR 2>&1 | grep 'Failed to add movie to Radarr' | grep -o '\"response\".*' | grep -q TMDB"
expect "and fusenet watches no film" test "$(db 'SELECT COUNT(*) FROM movie')" = 0
edit_config "s|^\[movies\]\$|[movies]\napi_key = \"$TMDB_KEY\"|"
expect "fusenet gets a key" test "$(reload_web)" = 200

# --- the film and two seasons, held in the queue so that their downloads can be seen
sab 'mode=pause' > /dev/null
expect "Retry in Seerr takes the film" test "$(seerr_code POST "/request/$film_request/retry")" = 200
linked() { [ "$(info "$1" "$2" '.externalServiceId != null')" = true ]; }
expect "Seerr has fusenet's number for it" wait_until 30 linked movie 603
expect "the request stands" request_is "$film_request" 2
expect "fusenet watches the film at 1080p" test "$(db 'SELECT tmdb, resolution FROM movie')" = '603|1080p'
request '{"mediaId": 1396, "tvdbId": 81189, "mediaType": "tv", "is4k": false, "seasons": [1, 2]}' > "$d/request-show.json"
show_request=$(jq .id "$d/request-show.json")
expect "seasons 1 and 2 of the show are requested" wait_until 30 linked tv 1396
expect "the request stands" request_is "$show_request" 2
monitored() { db 'SELECT group_concat(season || "x" || number || ":" || monitored, " ") FROM (SELECT * FROM episode ORDER BY season, number)'; }
expect "fusenet watches the show at 1080p, seasons 1 and 2 and not 3" \
  test "$(db 'SELECT tvdb, resolution FROM series') $(monitored)" = '81189|1080p 1x1:1 1x2:1 2x1:1 3x1:0'
grabbed() { grep '^download ' "$d/indexer-requests.txt" | cut -d' ' -f2 | LC_ALL=C sort | tr '\n' ' '; }
four='Film.2020.1080p.WEB-DL.H264-FUSE Show.S01E01.1080p.WEB.h264-FUSE Show.S01E02.1080p.WEB.h264-FUSE Show.S02E01.1080p.WEB.h264-FUSE '
grabbed_is() { [ "$(grabbed)" = "$1" ]; }
expect "fusenet grabs the film and the three episodes, and nothing of season 3" wait_until 180 grabbed_is "$four"

shown() { # TV|MOVIE ID COUNT: Seerr shows this many downloads of the title, after a look at its servers
  seerr_job download-sync && wait_until 3 info_is "$1" "$2" '.downloadStatus | length' "$3"
}
expect "Seerr shows the film's download" wait_until 60 shown movie 603 1
expect "and the three of the show" wait_until 60 shown tv 1396 3
info movie 603 .downloadStatus > "$d/downloads-film-held.json"
info tv 1396 .downloadStatus > "$d/downloads-show-held.json"
expect "each with all of its size left" \
  jq -es 'add | length == 4 and all(.[]; .size > 0 and .sizeLeft == .size)' "$d/downloads-film-held.json" "$d/downloads-show-held.json"
expect "and each episode by its season and number" \
  test "$(jq -r '[.[] | "\(.episode.seasonNumber)x\(.episode.episodeNumber)"] | sort | join(" ")' "$d/downloads-show-held.json")" = '1x1 1x2 2x1'
sab 'mode=config&name=speedlimit&value=100K' > /dev/null
sab 'mode=resume' > /dev/null
moving() { seerr_job download-sync && info movie 603 .downloadStatus > "$d/downloads-film-moving.json" &&
  jq -e '.[0] | .status == "downloading" and .sizeLeft > 0 and .sizeLeft < .size' "$d/downloads-film-moving.json"; }
expect "while it downloads, less and less of the film is left in Seerr" wait_until 60 moving
sab 'mode=config&name=speedlimit&value=0' > /dev/null

# --- filed, scanned, available
filed() { [ "$(db 'SELECT (SELECT COUNT(*) FROM movie WHERE file IS NOT NULL) + (SELECT COUNT(*) FROM episode WHERE file IS NOT NULL)')" = "$1" ]; }
expect "fusenet files the film and the three episodes" wait_until 180 filed 4
expect "Seerr's scans of its servers end" seerr_job radarr-scan sonarr-scan availability-sync
expect "the film is available in Seerr, and its request is completed" \
  test "$(info movie 603 .status) $(info movie 603 '[.requests[].status] | join(",")')" = '5 5'
expect "seasons 1 and 2 are available and the show partly" \
  test "$(info tv 1396 .status) $(info tv 1396 "$SEASONS")" = '4 1:5 2:5 3:1'
expect "the request of the show is completed" request_is "$show_request" 5
expect "Seerr's links open the pages of fusenet" \
  test "$(info movie 603 .serviceUrl) $(info tv 1396 .serviceUrl)" = 'http://fusenet:6789/radarr/movie/1 http://fusenet:6789/sonarr/series/1'
goes_to() { curl -s -o /dev/null -w '%{redirect_url}' "$WEB_URL$1"; }
expect "which are the film's and the show's" \
  test "$(goes_to /radarr/movie/1) $(goes_to /sonarr/series/1)" = "$WEB_URL/movies/1 $WEB_URL/series/1"
finished() { seerr_job download-sync && info_is movie 603 '.downloadStatus | length' 0 && info_is tv 1396 '.downloadStatus | length' 0; }
expect "no download is shown any more" wait_until 60 finished

# --- a third season
request '{"mediaId": 1396, "tvdbId": 81189, "mediaType": "tv", "is4k": false, "seasons": [3]}' > "$d/request-season-3.json"
expect "season 3 is requested" test "$(jq .status "$d/request-season-3.json")" = 2
expect "fusenet files it" wait_until 180 filed 5
expect "fetching nothing twice" test "$(grabbed)" = "${four}Show.S03E01.1080p.WEB.h264-FUSE "
expect "it is one show in fusenet still, with all three seasons watched" \
  test "$(db 'SELECT COUNT(*) FROM series') $(monitored)" = '1 1x1:1 1x2:1 2x1:1 3x1:1'
expect "Seerr scans again" seerr_job sonarr-scan availability-sync
expect "the show is available, every season" test "$(info tv 1396 .status) $(info tv 1396 "$SEASONS")" = '5 1:5 2:5 3:5'
expect "the request is completed" request_is "$(jq .id "$d/request-season-3.json")" 5

# --- the shows of the old Sonarr, beside fusenet and then without it
neighbours > "$d/neighbours-beside.txt"
expect "with fusenet beside the old Sonarr, its shows are as they were" \
  sh -c "[ -s '$d/neighbours-alone.txt' ] && cmp -s '$d/neighbours-alone.txt' '$d/neighbours-beside.txt'"
expect "the old Sonarr is taken out of Seerr" test "$(seerr_code DELETE /settings/sonarr/0)" = 200
expect "Seerr scans what is left" seerr_job sonarr-scan plex-full-scan availability-sync
neighbours > "$d/neighbours-replaced.txt"
expect "in its place, a wanted show is unknown and its request declined, one that Plex has not is deleted, one in Plex is available" \
  test "$(cat "$d/neighbours-replaced.txt")" = "$(printf 'Kept 7 \nWatched 5 \nWanted 1 3')"
expect "fusenet's own titles are available still" test "$(info movie 603 .status) $(info tv 1396 .status)" = '5 5'

# --- Delete in Seerr stops the watching and deletes no file
hashes() { find "$shows_folder" "$films_folder" -name '*.mkv' -exec shasum -a 256 {} + | LC_ALL=C sort -k2; }
hashes > "$d/library-before.txt"
expect "the library has five files, each as it was posted" \
  test "$(cut -d' ' -f1 "$d/library-before.txt" | sort)" = "$(cut -d' ' -f1 "$RUN/expected.sha256" | sort)"
for title in 'movie 603' 'tv 1396'; do
  read -r kind id <<< "$title"
  expect "Seerr deletes the $kind with its files" test "$(seerr_code DELETE "/media/$(info "$kind" "$id" .id)/file?is4k=false")" = 204
  expect "Seerr says that it is deleted" info_is "$kind" "$id" .status 7
done
expect "fusenet watches neither any more" test "$(db 'SELECT (SELECT COUNT(*) FROM movie) + (SELECT COUNT(*) FROM series)')" = 0
hashes > "$d/library-after.txt"
expect "and every file is still there" sh -c "[ -s '$d/library-before.txt' ] && cmp -s '$d/library-before.txt' '$d/library-after.txt'"

# --- asked for again, a title whose file stayed is there without another download
request '{"mediaId": 603, "mediaType": "movie", "is4k": false}' > "$d/request-film-again.json"
request '{"mediaId": 1396, "tvdbId": 81189, "mediaType": "tv", "is4k": false, "seasons": [1]}' > "$d/request-show-again.json"
expect "the film and season 1 are requested again, and fusenet has all five files" wait_until 60 filed 5
expect "Seerr scans once more" seerr_job radarr-scan sonarr-scan availability-sync
expect "the film and season 1 are available again" \
  test "$(info movie 603 .status) $(info tv 1396 '.seasons[] | select(.seasonNumber == 1) | .status')" = '5 5'
expect "and nothing more was fetched" test "$(grabbed)" = "${four}Show.S03E01.1080p.WEB.h264-FUSE "

# --- nothing leaked, nothing strange
sort -u "$d/tmdb-requests.txt" > "$d/tmdb-paths.txt"
expect "Seerr asked TMDB for the titles of this journey alone" \
  sh -c "[ -s '$d/tmdb-paths.txt' ] && ! grep -vE '^/3/(movie/603|tv/(1396|2001|2002|2003)|find/(81189|71001|71002|71003))\$' '$d/tmdb-paths.txt'"
expect "fusenet's log has none of its keys" \
  sh -c "! grep -rqF -e '$full' -e '$TMDB_KEY' '$WEB_DIR/logs' '$RUN/web.out' '$RUN/web.err'"
finish
