#!/usr/bin/env bash
# Journey: "Connect an app in one step" against real Sonarr, Radarr and Lidarr containers
# (feature: serve-connect-app, plan M10). The real binary, a real news server, a fake Newznab
# indexer, and the linuxserver images below, pinned by digest, on the host network. The Apps page
# is driven in headless Chrome for Sonarr (DevTools protocol, Node 22) and by its own form posts
# for Radarr and Lidarr:
#   - the Connect form of Sonarr adds fusenet as its indexer (one for each of fusenet's, with the
#     feed key, the app's categories among the indexer's caps, and the download client's id) and as
#     its SABnzbd download client (the full key, the host, port and category), and makes the
#     category in fusenet;
#   - Sonarr's own tests of each entry (`/indexer/test`, `/downloadclient/test`) pass, and so does
#     the page's Test button;
#   - a second sync changes nothing; what a user added to Sonarr is not touched by any of it;
#   - with sync off, a new feed key makes Sonarr's own test of the indexer fail, and turning sync on
#     brings the indexer's key right and Sonarr's test passes; the full key does the same for the
#     download client; a client the user deleted in Sonarr is made again, with the indexers' grabs
#     pointed at it;
#   - a renamed fusenet indexer is renamed in Sonarr under the same number, a turned-off one is
#     removed, a new one is added, and a deleted one is removed;
#   - Sonarr, which has the series Pioneer One (released under a Creative Commons licence), finds a
#     release through fusenet's indexer, grabs it by sending it to fusenet's SABnzbd API, shows
#     fusenet's job in its queue, and imports the finished download from fusenet's folder: the file
#     in its library is the file the news server was given;
#   - Disconnect removes what fusenet made and nothing else, and the app leaves the settings;
#   - Radarr and Lidarr connect the same way, with their own category fields and API roots, and
#     pass their own tests;
#   - no key is in a log or a page, and what the database holds of a key is a digest.
# A machine with no Docker (or no way to pull the images), no Chrome or no Node 22 says SKIP.
#
# Pinned images (the tag was `latest` on 2026-12-06):
#   Sonarr 4.0.20.3014  lscr.io/linuxserver/sonarr@sha256:8f4571cb63ab8f187723a0aa23c9346f5d12b85352e864267e1885ccbafca535
#   Radarr 7.0.3.10918  lscr.io/linuxserver/radarr@sha256:77dff080a4596fc5d13ed3af0753aa34747d7b600b8d7b831b6f5bb9e1cbeb9b
#   Lidarr 3.1.6.5079   lscr.io/linuxserver/lidarr@sha256:3f8b3852b29be71c5cc3d070350d9993931323c96d0fadfbc64235794b3fc1af
# Needs:
#   FIXTURE=sonarr-import-video scripts/launch.sh --serve --serve-news --serve-indexer
# (a real 11 minute video, which Sonarr reads the media information of to know it is no sample: the
# grab and import in the middle needs it; random bytes under any name are left `importPending`).
# `DOCKER` names the command that runs Docker (default: `docker`, else `sudo -n docker`). The
# journey removes every container it starts, and the folders of their settings, when it ends.
# Writes evidence/serve-connect-app/ in the run directory: result.txt, browser.txt, images.txt,
# the screenshots apps-<desktop|phone>-<light|dark>.png, problems.json, and sonarr-*.json (what
# Sonarr held at the end of each step), and copies the screenshots to target/verify-evidence/m10-apps/.
#
# usage: scripts/serve-connect-app.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
. "$here/browser.sh"
use_run "${1:-}"
begin serve-connect-app

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-connect-app.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] && [ "${INDEXER_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-indexer" >&2; exit 2; }

d=$RUN/evidence/serve-connect-app
mkdir -p "$d"

IMAGE_SONARR=lscr.io/linuxserver/sonarr@sha256:8f4571cb63ab8f187723a0aa23c9346f5d12b85352e864267e1885ccbafca535
IMAGE_RADARR=lscr.io/linuxserver/radarr@sha256:77dff080a4596fc5d13ed3af0753aa34747d7b600b8d7b831b6f5bb9e1cbeb9b
IMAGE_LIDARR=lscr.io/linuxserver/lidarr@sha256:3f8b3852b29be71c5cc3d070350d9993931323c96d0fadfbc64235794b3fc1af

# --- Docker, or SKIP
if [ -n "${DOCKER:-}" ]; then
  docker_cmd=($DOCKER)
elif docker info > /dev/null 2>&1; then
  docker_cmd=(docker)
elif sudo -n docker info > /dev/null 2>&1; then
  docker_cmd=(sudo -n docker)
else
  echo "SKIP  there is no Docker to run Sonarr in (docker info fails, and so does sudo -n docker info)" | tee -a "$RESULT"
  finish
fi
dk() { "${docker_cmd[@]}" "$@"; }
for image in "$IMAGE_SONARR" "$IMAGE_RADARR" "$IMAGE_LIDARR"; do
  if ! dk image inspect "$image" > /dev/null 2>&1 && ! dk pull -q "$image" > "$d/pull.txt" 2>&1; then
    echo "SKIP  the image $image is not here and cannot be pulled: $(tail -1 "$d/pull.txt")" | tee -a "$RESULT"
    finish
  fi
done
{ for image in "$IMAGE_SONARR" "$IMAGE_RADARR" "$IMAGE_LIDARR"; do
    echo "$image $(dk image inspect "$image" --format '{{index .Config.Labels "build_version"}}')"
  done; } > "$d/images.txt"

if ! browser_start 1280 800 light 2> "$d/browser-start.txt"; then
  echo "SKIP  there is no browser to drive: $(cat "$d/browser-start.txt")" | tee -a "$RESULT"
  finish
fi
echo "browser: $BROWSER_VERSION" > "$d/browser.txt"

containers=()
extra=()
stop_all() {
  browser_stop
  [ ${#extra[@]} -eq 0 ] || kill "${extra[@]}" 2> /dev/null
  [ ${#containers[@]} -eq 0 ] || dk rm -f -v "${containers[@]}" > /dev/null 2>&1
  rm -rf "$RUN/arr"
}
trap stop_all EXIT

# --- the apps
mkdir -p "$RUN/arr"
KEY_OF_sonarr=$(printf 'sonarr-%s' "$RUN" | shasum | cut -c1-32)
KEY_OF_radarr=$(printf 'radarr-%s' "$RUN" | shasum | cut -c1-32)
KEY_OF_lidarr=$(printf 'lidarr-%s' "$RUN" | shasum | cut -c1-32)
API_OF_sonarr=/api/v3
API_OF_radarr=/api/v3
API_OF_lidarr=/api/v1

start_arr() { # KIND IMAGE: starts the container on a free port, and waits until its API answers
  local kind=$1 image=$2 port key branch=master
  port=$(free_port) || return 1
  key=$(eval echo "\$KEY_OF_$kind")
  [ "$kind" = sonarr ] && branch=main
  mkdir -p "$RUN/arr/$kind-config"
  cat > "$RUN/arr/$kind-config/config.xml" << XML
<Config>
  <BindAddress>*</BindAddress>
  <Port>$port</Port>
  <ApiKey>$key</ApiKey>
  <AuthenticationMethod>None</AuthenticationMethod>
  <AuthenticationRequired>DisabledForLocalAddresses</AuthenticationRequired>
  <LogLevel>info</LogLevel>
  <UpdateMechanism>Docker</UpdateMechanism>
  <Branch>$branch</Branch>
</Config>
XML
  local name="fusenet-verify-$kind-$$"
  # shellcheck disable=SC2046
  dk run -d --name "$name" --network host -e PUID="$(id -u)" -e PGID="$(id -g)" -e TZ=UTC \
    -v "$RUN/arr/$kind-config:/config" $(eval echo "\$VOLUMES_OF_$kind") "$image" > "$d/$kind-container.txt" 2>&1 || return 1
  containers+=("$name")
  eval "URL_OF_$kind=http://127.0.0.1:$port"
  wait_until 120 curl -fs -m 3 -o /dev/null -H "X-Api-Key: $key" "http://127.0.0.1:$port$(eval echo "\$API_OF_$kind")/system/status"
}
# arr KIND METHOD PATH [JSON]: the app's API with its key
arr() {
  local kind=$1 method=$2 path=$3 body=${4:-}
  local url key api
  url=$(eval echo "\$URL_OF_$kind")
  key=$(eval echo "\$KEY_OF_$kind")
  api=$(eval echo "\$API_OF_$kind")
  if [ -n "$body" ]; then
    curl -s -m 90 -X "$method" -H "X-Api-Key: $key" -H 'Content-Type: application/json' --data "$body" "$url$api$path"
  else
    curl -s -m 90 -X "$method" -H "X-Api-Key: $key" "$url$api$path"
  fi
}
# arr_status KIND METHOD PATH JSON: only the HTTP status of the answer
arr_status() {
  local kind=$1 method=$2 path=$3 body=${4:-}
  local url key api
  url=$(eval echo "\$URL_OF_$kind")
  key=$(eval echo "\$KEY_OF_$kind")
  api=$(eval echo "\$API_OF_$kind")
  curl -s -m 90 -o /dev/null -w '%{http_code}' -X "$method" -H "X-Api-Key: $key" -H 'Content-Type: application/json' --data "$body" "$url$api$path"
}

# Sonarr sees the folder fusenet finishes jobs in, and a library, at the paths fusenet and this script
# know them by: a download client says where a finished job is, and the app imports from there.
LIBRARY=$RUN/arr/library
mkdir -p "$WEB_COMPLETE" "$LIBRARY"
VOLUMES_OF_sonarr="-v $WEB_COMPLETE:$WEB_COMPLETE -v $LIBRARY:$LIBRARY"
expect "Sonarr starts and answers its API" start_arr sonarr "$IMAGE_SONARR"
expect "Sonarr says it is Sonarr 4.0.20.3014" \
  test "$(arr sonarr GET /system/status | jq -r '.appName + " " + .version')" = 'Sonarr 4.0.20.3014'

arr_passes() { [[ "$(arr_status "$@")" == 2* ]]; } # the app's own test answered 200 or 204
arr_fails() { [[ "$(arr_status "$@")" == 4* ]]; }  # and refused with a 400

# --- fusenet's side
config=$WEB_DIR/config.toml
password=journey-password-m10
printf '%s\n' "$password" | "$FUSENET" auth set-password --config "$config" > "$d/set-password.txt" 2>&1
expect "auth set-password sets the password of the running server" grep -q 'running server reloaded' "$d/set-password.txt"
login() { # PASSWORD: a curl session, as its cookie value
  curl -si -m 20 -H "Origin: $WEB_URL" --data-urlencode "password=$1" "$WEB_URL/login" |
    sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1
}
session=$(login "$password")
expect "a curl session works" test -n "$session"
page() { curl -s -m 60 -b "fusenet_session=$session" "$WEB_URL$1"; }
token() { page /settings/apps | sed -n 's/.*name="csrf" value="\([0-9a-f]*\)".*/\1/p' | head -1; }
post() { # PATH field=value...: a form post of the browser's, with its token and the same origin
  local path=$1 args=() field
  shift
  for field in "$@"; do args+=(--data-urlencode "$field"); done
  curl -s -m 180 -o /dev/null -w '%{http_code} %{redirect_url}' -b "fusenet_session=$session" -H "Origin: $WEB_URL" \
    --data-urlencode "csrf=$(token)" "${args[@]}" "$WEB_URL$path"
}
full=$(web_key)
feed=$(feed_key)
# steps_of APP: the lines of the last report of the app at /settings/apps, as "subject text"
steps_of() {
  page /settings/apps | python3 -I -c '
import re, sys
html = sys.stdin.read()
for card in re.split(r"<li class=\"item(?: item--off)?\" id=\"app-\d+\">", html)[1:]:
    name = re.search(r"<span class=\"item-name\">(.*?)</span>", card).group(1)
    if name != sys.argv[1]:
        continue
    for subject, text in re.findall(r"<span class=\"step-subject\">(.*?)</span> <span class=\"step-text\">(.*?)</span>", card):
        print(subject + " | " + text)' "$1"
}
step_is() { steps_of "$1" | grep -qxF "$2"; } # APP "subject | text"
chip_of() { # APP: the status chip of the app's card
  page /settings/apps | python3 -I -c '
import re, sys
html = sys.stdin.read()
for card in re.split(r"<li class=\"item(?: item--off)?\" id=\"app-\d+\">", html)[1:]:
    if "<span class=\"item-name\">" + sys.argv[1] + "</span>" in card:
        match = re.search(r"data-f=\"status\">(.*?)</span>", card)
        print(match.group(1) if match else "")' "$1"
}
chip_is() { [ "$(chip_of "$1")" = "$2" ]; }
reload_config() { reload_web | grep -qx 200; }
indexer_names() { arr "$1" GET /indexer | jq -r '.[].name'; } # KIND
has_indexer() { indexer_names "$1" | grep -qxF "$2"; }        # KIND NAME
lacks_indexer() { ! has_indexer "$1" "$2"; }

# --- what a user put in Sonarr before fusenet came, which must come out as it went in
own_indexer=$(jq -c '.[0] | .name = "Mine (users own)" | .enableRss = false | .enableAutomaticSearch = false | .enableInteractiveSearch = false
  | (.fields[] | select(.name == "baseUrl")).value = "http://127.0.0.1:9/" | (.fields[] | select(.name == "apiKey")).value = "theirs"' \
  "$ROOT/fixtures/apps/sonarr/indexer-schema.json")
own_client=$(jq -c '.[0] | .name = "My SABnzbd" | .enable = false
  | (.fields[] | select(.name == "host")).value = "sab.invalid" | (.fields[] | select(.name == "apiKey")).value = "theirs"' \
  "$ROOT/fixtures/apps/sonarr/downloadclient-schema.json")
arr sonarr POST '/indexer?forceSave=true' "$own_indexer" > "$d/own-indexer.json"
arr sonarr POST '/downloadclient?forceSave=true' "$own_client" > "$d/own-client.json"
expect "Sonarr has an indexer and a download client of the user's own" \
  test "$(jq -r .name "$d/own-indexer.json")|$(jq -r .name "$d/own-client.json")" = 'Mine (users own)|My SABnzbd'
own_state() { # what the user's two entries look like now, in a fixed form
  { arr sonarr GET /indexer | jq -S '.[] | select(.name == "Mine (users own)")'
    arr sonarr GET /downloadclient | jq -S '.[] | select(.name == "My SABnzbd")'; }
}
own_state > "$d/own-before.json"

# --- the empty Apps page, then Connect in the browser
browser_login() { # the browser's session ends with every key that is changed, so it signs in again
  b_goto "$WEB_URL/login" > /dev/null
  b_eval "document.querySelector('#password').value = '$password'; document.querySelector('form').requestSubmit(); true" > /dev/null
  b_wait "location.pathname === '/'" 15 > /dev/null
}
expect "the login page loads" b_goto "$WEB_URL/login"
b_eval "document.querySelector('#password').value = '$password'; document.querySelector('form').requestSubmit(); true" > /dev/null
expect "the right password lands on Home" b_wait "location.pathname === '/'" 15
expect "the Apps page loads, with no app on it and the form to connect one" b_goto "$WEB_URL/settings/apps"
expect "the form leaves the address of fusenet empty for a visit by a loopback address" \
  test "$(b_eval "document.querySelector('#anew-fusenet_url').value")" = ''
expect "and the connect box is open, since no app is connected" \
  test "$(b_eval "document.querySelector('#app-new').open")" = true
expect "and has no key in it" test "$(b_eval "document.querySelector('#anew-api_key').value")" = ''
expect "no app is listed yet" test "$(b_eval "document.querySelectorAll('#apps .item').length")" = 0

b_eval "
  document.querySelector('#anew-kind').value = 'sonarr';
  document.querySelector('#anew-url').value = '$URL_OF_sonarr';
  document.querySelector('#anew-api_key').value = '$KEY_OF_sonarr';
  document.querySelector('#anew-category').value = 'shows';
  document.querySelector('#anew-fusenet_url').value = '$WEB_URL';
  true" > /dev/null
b_eval "document.querySelector('#app-new form').requestSubmit(); true" > /dev/null
expect "Connect lands on the Apps page with the app's card saying In step" \
  b_wait "location.pathname === '/settings/apps' && document.querySelector('#app-0 [data-f=status]')?.textContent === 'In step'" 120

# --- what Sonarr holds
arr sonarr GET /downloadclient | jq -S '[.[] | select(.name == "fusenet")]' > "$d/sonarr-client.json"
arr sonarr GET /indexer | jq -S '[.[] | select(.name == "Fake (fusenet)")]' > "$d/sonarr-indexer.json"
field_of() { jq -r --arg name "$2" '.[0].fields[] | select(.name == $name) | .value | tojson' "$1"; }
expect "Sonarr has one download client called fusenet" test "$(jq length "$d/sonarr-client.json")" = 1
expect "it is a SABnzbd client, turned on, at fusenet's host and port, with no TLS" \
  test "$(jq -r '.[0] | .implementation + " " + (.enable | tostring)' "$d/sonarr-client.json")|$(field_of "$d/sonarr-client.json" host)|$(field_of "$d/sonarr-client.json" port)|$(field_of "$d/sonarr-client.json" useSsl)" = "Sabnzbd true|\"127.0.0.1\"|$WEB_PORT|false"
expect "its category is the one of the form, and Sonarr shows its key masked" \
  test "$(field_of "$d/sonarr-client.json" tvCategory)|$(field_of "$d/sonarr-client.json" apiKey)" = '"shows"|"********"'
expect "Sonarr has one Newznab indexer called Fake (fusenet)" test "$(jq length "$d/sonarr-indexer.json")" = 1
expect "its address is fusenet's per-indexer address, with the API path /api" \
  test "$(field_of "$d/sonarr-indexer.json" baseUrl)|$(field_of "$d/sonarr-indexer.json" apiPath)" = "\"$WEB_URL/3/\"|\"/api\""
expect "it searches the app's categories that the indexer's caps list, and anime in 5070" \
  test "$(field_of "$d/sonarr-indexer.json" categories)|$(field_of "$d/sonarr-indexer.json" animeCategories)" = '[5000,5010,5020,5030,5040,5045,5050,5090]|[5070]'
expect "its grabs go to the download client fusenet made, and it is turned on for every kind of search" \
  test "$(jq -r '.[0] | [.downloadClientId, .enableRss, .enableAutomaticSearch, .enableInteractiveSearch] | tojson' "$d/sonarr-indexer.json")" = "[$(jq -r '.[0].id' "$d/sonarr-client.json"),true,true,true]"
expect "fusenet made the category shows, with its folder and Newznab category 5000" \
  test "$(python3 -I -c "
import tomllib
cats = [c for c in tomllib.load(open('$config', 'rb'))['category'] if c['name'] == 'shows']
print(cats[0]['dir'], cats[0]['newznab'])")" = 'shows [5000]'
expect "the app is in config.toml with its key and its address of fusenet, and sync is on" \
  test "$(python3 -I -c "
import tomllib
app = tomllib.load(open('$config', 'rb'))['app'][0]
print(app['name'], app['kind'], app['url'] == '$URL_OF_sonarr', app['api_key'] == '$KEY_OF_sonarr', app['fusenet_url'] == '$WEB_URL', app['category'], app.get('sync', 'full'))")" = 'sonarr sonarr True True True shows full'
expect "fusenet remembers the two entries it made, by Sonarr's numbers" \
  test "$(db "SELECT kind || ':' || local_id || ':' || remote_id FROM app_remote WHERE app = 'sonarr' ORDER BY kind")" = "client:0:$(jq -r '.[0].id' "$d/sonarr-client.json")
indexer:3:$(jq -r '.[0].id' "$d/sonarr-indexer.json")"
expect "what it remembers of each key is a digest and not the key" \
  test "$(db "SELECT count(*) FROM app_remote WHERE length(key_digest) = 32")" = 2

# --- Sonarr's own tests, and the page's
indexer_id=$(jq -r '.[0].id' "$d/sonarr-indexer.json")
client_id=$(jq -r '.[0].id' "$d/sonarr-client.json")
expect "Sonarr's own test of the indexer passes (/indexer/test)" \
  arr_passes sonarr POST /indexer/test "$(arr sonarr GET "/indexer/$indexer_id")"
expect "Sonarr's own test of the download client passes (/downloadclient/test)" \
  arr_passes sonarr POST /downloadclient/test "$(arr sonarr GET "/downloadclient/$client_id")"
b_click "#app-0 button[data-act=test]" > /dev/null
expect "the page's Test button reports the app's own test passed for both entries" \
  b_wait "document.querySelector('#app-0 [data-f=test]')?.textContent.endsWith(': all passed.') && Array.from(document.querySelectorAll('#app-0 [data-f=step]')).every((li) => !li.textContent.startsWith('Test: '))" 90

# --- a second sync changes nothing, and the user's entries are as they were
b_click "#app-0 button[data-act=sync]" > /dev/null
expect "the sync lists the client and the indexer as they should be" \
  b_wait "Array.from(document.querySelectorAll('#app-0 [data-f=step]')).map((li) => li.textContent).join('|') === 'Download client fusenet as it should be|Fake (fusenet) as it should be'" 90
expect "Sonarr's numbers for the two entries are the same" \
  test "$(arr sonarr GET /indexer | jq -r '.[] | select(.name == "Fake (fusenet)") | .id')|$(arr sonarr GET /downloadclient | jq -r '.[] | select(.name == "fusenet") | .id')" = "$indexer_id|$client_id"
own_state > "$d/own-after-sync.json"
expect "the user's indexer and download client are exactly as they were" cmp -s "$d/own-before.json" "$d/own-after-sync.json"


# --- sync off, a new feed key, and Sonarr's own test as the control
save_sonarr() { # sync|nosync: saves the Sonarr card as it stands, with the sync box checked or not
  local fields=(was=sonarr "url=$URL_OF_sonarr" "api_key=**********" "fusenet_url=$WEB_URL" category=shows)
  [ "$1" = sync ] && fields+=(sync=on)
  post /settings/apps/0/save "${fields[@]}"
}
expect "saving the card with the sync box unchecked turns sync off, and the key stays" \
  test "$(save_sonarr nosync | cut -d' ' -f1)" = 303
expect "the card says sync is off" wait_until 30 chip_is sonarr 'Sync is off'
expect "the key in config.toml is still the app's" \
  test "$(python3 -I -c "import tomllib; app = tomllib.load(open('$config', 'rb'))['app'][0]; print(app['api_key'] == '$KEY_OF_sonarr', app['sync'])")" = 'True off'
expect "a new feed key is made on the Security page" \
  test "$(post /settings/security/rotate/feed | cut -d' ' -f1)" = 303
new_feed=$(feed_key)
expect "the feed key changed" test "$new_feed" != "$feed"
session=$(login "$password")
browser_login
expect "with sync off, Sonarr's own test of the indexer fails: it still holds the old feed key" \
  arr_fails sonarr POST /indexer/test "$(arr sonarr GET "/indexer/$indexer_id")"
expect "and the card still says sync is off, with nothing done" \
  test "$(chip_of sonarr)" = 'Sync is off'
save_sonarr sync > /dev/null
expect "turning sync back on syncs at once, and the card says In step" wait_until 60 chip_is sonarr 'In step'
expect "the sync updated the key of the indexer and nothing else" \
  wait_until 60 step_is sonarr 'Fake (fusenet) | updated (key)'
expect "and left the download client as it was" step_is sonarr 'Download client fusenet | as it should be'
expect "Sonarr's own test of the indexer passes again" \
  arr_passes sonarr POST /indexer/test "$(arr sonarr GET "/indexer/$indexer_id")"

add_indexer() { # ID NAME SHOW TVDB RELEASES NEWEST PRIORITY
  local id=$1 name=$2 show=$3 tvdb=$4 releases=$5 newest=$6 priority=$7 port
  : > "$RUN/indexer-$id.faults"
  : > "$RUN/indexer-$id.requests"
  nohup "$INDEXER" --nzb "$RUN/post.nzb" --api-key "verify-app-$id-key-0123456789abcdef0123" \
    --show "$show" --tvdb "$tvdb" --releases "$releases" --newest "$newest" ${INDEXER_EXTRA:-} \
    --faults-file "$RUN/indexer-$id.faults" --requests-file "$RUN/indexer-$id.requests" \
    > "$RUN/indexer-$id.out" 2> "$RUN/indexer-$id.err" &
  extra+=($!)
  disown
  for _ in $(seq 100); do grep -q '^listening ' "$RUN/indexer-$id.out" && break; sleep 0.1; done
  port=$(sed -n 's/^listening .*:\([0-9]*\)$/\1/p' "$RUN/indexer-$id.out")
  {
    echo
    echo "[[indexer]]"
    echo "id = $id"
    echo "name = \"$name\""
    echo "url = \"http://127.0.0.1:$port\""
    echo "api_key = \"verify-app-$id-key-0123456789abcdef0123\""
    echo "allow_private = true"
    echo "priority = $priority"
  } >> "$config"
}
# --- a new full key reaches the download client with no click
old_full=$full
new_full=$(sab 'mode=config&name=set_apikey' | jq -r .apikey)
expect "a new full key was made" test -n "$new_full" -a "$new_full" != "$old_full" -a "$new_full" != null
session=$(login "$password")
browser_login
expect "the sync that the new key asks for updates the key of the download client, and only that" \
  wait_until 60 step_is sonarr 'Download client fusenet | updated (key)'
expect "the indexer, which holds the feed key, is as it should be" step_is sonarr 'Fake (fusenet) | as it should be'
expect "Sonarr's own test of the download client passes with the new key" \
  arr_passes sonarr POST /downloadclient/test "$(arr sonarr GET "/downloadclient/$client_id")"
full=$new_full

# --- a grab and an import, end to end: Sonarr finds a release through fusenet's indexer, sends it to
# fusenet's SABnzbd API, waits for fusenet to finish it, and imports the file from fusenet's folder
mkv=Pioneer.One.S01E01.1080p.WEB.h264-FUSE.mkv
expect "the journey was launched with the video that Sonarr can import (FIXTURE=sonarr-import-video)" \
  test -s "$RUN/payload/$mkv"
add_indexer 6 PO Pioneer.One 170551 3 1699998200 20
expect "the server reads the indexer that lists the series by its name" reload_config
expect "Sonarr gets it as PO (fusenet)" wait_until 60 has_indexer sonarr 'PO (fusenet)'
arr sonarr POST /rootfolder "$(jq -nc --arg path "$LIBRARY" '{path: $path}')" > /dev/null
series=$(arr sonarr GET '/series/lookup?term=tvdb:170551' | jq -c --arg path "$LIBRARY" '.[0] | . + {qualityProfileId: 1, rootFolderPath: $path, monitored: true, seasonFolder: true, addOptions: {searchForMissingEpisodes: false, monitor: "all"}}')
expect "Sonarr adds the series Pioneer One (TVDB 170551), which its own lookup finds on the internet" \
  test "$(arr sonarr POST /series "$series" | jq -r .title)" = 'Pioneer One'
episode_id() { arr sonarr GET '/episode?seriesId=1' | jq -r '.[] | select(.seasonNumber == 1 and .episodeNumber == 1) | .id'; }
episode_known() { test -n "$(episode_id)"; }
expect "Sonarr knows the episodes of the series" wait_until 60 episode_known
episode=$(episode_id)
arr sonarr GET "/release?episodeId=$episode" | jq -c '[.[] | select(.indexer == "PO (fusenet)") | {guid, title, indexerId, rejected, downloadAllowed}]' > "$d/sonarr-release.json"
expect "Sonarr's search through fusenet's indexer finds Pioneer.One.S01E01 and would take it" \
  test "$(jq -r '.[0] | .title + " " + (.rejected | tostring) + " " + (.downloadAllowed | tostring)' "$d/sonarr-release.json")" = 'Pioneer.One.S01E01.1080p.WEB.h264-FUSE false true'
# A small fixture can be imported before the first queue poll. Keep it in
# the download client until Sonarr has shown the job.
expect "fusenet pauses before Sonarr sends the release" test "$(sab mode=pause | jq -r .status)" = true
expect "Sonarr grabs it: the release goes to the download client fusenet" \
  test "$(arr sonarr POST /release "$(jq -c '.[0] | {guid, indexerId}' "$d/sonarr-release.json")" | jq -r .guid)" = tvdb170551s1e1
queue_has_fusenet() { arr sonarr GET /queue | jq -e '[.records[] | select(.downloadClient == "fusenet")] | length > 0' > /dev/null; }
arr sonarr POST /command '{"name":"CheckForFinishedDownload"}' > /dev/null
expect "Sonarr's queue shows the job, under the download client fusenet" wait_until 60 queue_has_fusenet
expect "fusenet resumes the queued release" test "$(sab mode=resume | jq -r .status)" = true
imported() { [ "$(arr sonarr GET '/episodefile?seriesId=1' | jq length)" -gt 0 ]; }
wait_imported() { # Sonarr looks at its download clients once a minute; this asks it to, every 3 s
  local end=$((SECONDS + 180))
  while ! imported; do
    [ "$SECONDS" -lt "$end" ] || return 1
    arr sonarr POST /command '{"name":"CheckForFinishedDownload"}' > /dev/null
    wait_until 3 imported
  done
}
expect "Sonarr imports the finished download from fusenet's folder" wait_imported
library_file=$(arr sonarr GET '/episodefile?seriesId=1' | jq -r '.[0].path')
expect "the file in Sonarr's library is the file the news server was given, byte for byte" \
  test "$(shasum -a 256 "$library_file" | cut -d' ' -f1)" = "$(grep "  $mkv\$" "$RUN/expected.sha256" | cut -d' ' -f1)"
expect "Sonarr's history says grabbed from fusenet and imported" \
  test "$(arr sonarr GET '/history?pageSize=20' | jq -r '[.records[] | .eventType] | sort | join(",")')" = 'downloadFolderImported,grabbed'
expect "the download that Sonarr imported was in fusenet's folder, in the category it asked for" \
  test "$(arr sonarr GET '/history?pageSize=20' | jq -r '.records[] | select(.eventType == "downloadFolderImported") | .data.droppedPath')" = "$WEB_COMPLETE/shows/Pioneer.One.S01E01.1080p.WEB.h264-FUSE/$mkv"
python3 -I - "$config" << 'PY'
import re, sys
path = sys.argv[1]
text = open(path).read()
text = re.sub(r"\n\[\[indexer\]\]\nid = 6\n(?:(?!\[\[|\[).*\n)*", "\n", text)
open(path, "w").write(text)
PY
expect "the server reads the settings without the series' indexer" reload_config
expect "its entry is removed from Sonarr" wait_until 60 lacks_indexer sonarr 'PO (fusenet)'

# --- a download client the user deleted in Sonarr is made again
arr sonarr DELETE "/downloadclient/$client_id" > /dev/null
expect "the user deleted fusenet's client in Sonarr" \
  test "$(arr sonarr GET /downloadclient | jq '[.[] | select(.name == "fusenet")] | length')" = 0
b_goto "$WEB_URL/settings/apps" > /dev/null
b_click "#app-0 button[data-act=sync]" > /dev/null
expect "Sync now makes the client again" \
  b_wait "Array.from(document.querySelectorAll('#app-0 [data-f=step]')).map((li) => li.textContent).join('|').startsWith('Download client fusenet added|')" 90
new_client_id=$(arr sonarr GET /downloadclient | jq -r '.[] | select(.name == "fusenet") | .id')
expect "it has a new number" test -n "$new_client_id" -a "$new_client_id" != "$client_id"
expect "the indexer's grabs go to it" \
  test "$(arr sonarr GET "/indexer/$indexer_id" | jq -r .downloadClientId)" = "$new_client_id"
expect "fusenet remembers the new number" \
  test "$(db "SELECT remote_id FROM app_remote WHERE app = 'sonarr' AND kind = 'client'")" = "$new_client_id"
client_id=$new_client_id

# --- fusenet's indexers: renamed, turned off and on, one more, one less
indexer_enabled() { # ID true|false: the `enabled` key of the [[indexer]] with this id in config.toml
  python3 -I - "$config" "$1" "$2" << 'PY'
import re, sys
path, ident, state = sys.argv[1:4]
text = open(path).read()
blocks = re.split(r"(?m)^(?=\[)", text)
for position, block in enumerate(blocks):
    if block.startswith("[[indexer]]") and re.search(rf"(?m)^id = {ident}$", block):
        block = re.sub(r"(?m)^enabled = .*\n", "", block)
        if state == "false":
            block = re.sub(rf"(?m)^(id = {ident}\n)", r"\1enabled = false\n", block)
        blocks[position] = block
open(path, "w").write("".join(blocks))
PY
}
rename_fake() { sed -i "/^\[\[indexer\]\]/,/^$/ s/^name = \"$1\"/name = \"$2\"/" "$config"; }
rename_fake Fake 'Fake renamed'
expect "the server reads the renamed indexer" reload_config
expect "the entry in Sonarr is renamed" wait_until 60 has_indexer sonarr 'Fake renamed (fusenet)'
expect "and it has the number it had" \
  test "$(arr sonarr GET /indexer | jq -r '.[] | select(.name == "Fake renamed (fusenet)") | .id')" = "$indexer_id"
expect "the card says the rename was an update of the name" step_is sonarr 'Fake renamed (fusenet) | updated (name)'
indexer_enabled 3 false
expect "the server reads the indexer turned off" reload_config
expect "the entry is removed from Sonarr" wait_until 60 lacks_indexer sonarr 'Fake renamed (fusenet)'
expect "the card says why" step_is sonarr 'Fake renamed (fusenet) | removed, since it is turned off in fusenet'
expect "fusenet remembers no indexer of the app" test "$(db "SELECT count(*) FROM app_remote WHERE app = 'sonarr' AND kind = 'indexer'")" = 0
own_state > "$d/own-after-off.json"
expect "the user's entries are as they were" cmp -s "$d/own-before.json" "$d/own-after-off.json"
indexer_enabled 3 true
expect "the server reads the indexer turned on" reload_config
expect "it is added again" wait_until 60 step_is sonarr 'Fake renamed (fusenet) | added'

add_indexer 4 Other Other 5555 6 1699998200 12
expect "the server reads the second indexer" reload_config
expect "it is added to Sonarr as Other (fusenet)" wait_until 60 has_indexer sonarr 'Other (fusenet)'
expect "with the priority fusenet gave it" \
  test "$(arr sonarr GET /indexer | jq -r '.[] | select(.name == "Other (fusenet)") | .priority')" = 12
expect "Sonarr's own test of it passes" \
  arr_passes sonarr POST /indexer/test "$(arr sonarr GET /indexer | jq -c '.[] | select(.name == "Other (fusenet)")')"
expect "fusenet remembers both of its indexers" test "$(db "SELECT group_concat(local_id) FROM (SELECT local_id FROM app_remote WHERE app = 'sonarr' AND kind = 'indexer' ORDER BY local_id)")" = '3,4'
python3 -I - "$config" << 'PY'
import re, sys
path = sys.argv[1]
text = open(path).read()
text = re.sub(r"\n\[\[indexer\]\]\nid = 4\n(?:(?!\[\[|\[).*\n)*", "\n", text)
open(path, "w").write(text)
PY
expect "the server reads the settings without the second indexer" reload_config
expect "the entry of the second indexer is removed from Sonarr" wait_until 60 lacks_indexer sonarr 'Other (fusenet)'

# --- Radarr and Lidarr, connected with the form's own post
# An indexer with movies and albums, which Radarr and Lidarr need: an app refuses an indexer that
# returns nothing in its categories, and the fake one that every journey has lists episodes only.
INDEXER_EXTRA='--movies 3 --albums 3' add_indexer 5 Media Media 7777 3 1699997000 20
expect "the server reads the third indexer" reload_config
expect "Sonarr gets it as Media (fusenet), since it lists episodes too" wait_until 60 has_indexer sonarr 'Media (fusenet)'
for kind in radarr lidarr; do
  case $kind in radarr) image=$IMAGE_RADARR category_field=movieCategory category=movies index=1 ;; lidarr) image=$IMAGE_LIDARR category_field=musicCategory category=music index=2 ;; esac
  expect "$kind starts and answers its API" start_arr "$kind" "$image"
  url=$(eval echo "\$URL_OF_$kind")
  key=$(eval echo "\$KEY_OF_$kind")
  expect "connecting $kind is a 303 to its card" \
    test "$(post /settings/apps/new/connect "kind=$kind" "url=$url" "api_key=$key" "fusenet_url=$WEB_URL" category= sync=on | cut -d' ' -f1)" = 303
  expect "the $kind card says the app refused the indexer that lists no $category release, in its own words" \
    wait_until 120 step_is "$kind" 'Fake renamed (fusenet) | failed: Query successful, but no results in the configured categories were returned from your indexer. This may be an issue with the indexer or your indexer category settings.'
  expect "and that card says Needs attention" test "$(chip_of "$kind")" = 'Needs attention'
  arr "$kind" GET /downloadclient | jq -S '[.[] | select(.name == "fusenet")]' > "$d/$kind-client.json"
  arr "$kind" GET /indexer | jq -S '[.[] | select(.name | endswith("(fusenet)"))]' > "$d/$kind-indexer.json"
  expect "$kind has fusenet's client, with the category field of $kind set to the default of its kind" \
    test "$(jq length "$d/$kind-client.json")|$(field_of "$d/$kind-client.json" "$category_field")" = "1|\"$category\""
  expect "$kind has only the indexer it accepted: Media (fusenet), with categories of its own kind" \
    test "$(jq -r '[.[].name] | join(",")' "$d/$kind-indexer.json")|$(field_of "$d/$kind-indexer.json" categories | jq 'length > 0')" = 'Media (fusenet)|true'
  expect "fusenet remembers only the entries the app has: the client and Media" \
    test "$(db "SELECT kind || ':' || local_id FROM app_remote WHERE app = '$kind' ORDER BY kind, local_id" | tr '\n' ' ')" = 'client:0 indexer:5 '
  expect "$kind's own test of the indexer passes" \
    arr_passes "$kind" POST /indexer/test "$(jq -c '.[0]' "$d/$kind-indexer.json")"
  expect "$kind's own test of the download client passes" \
    arr_passes "$kind" POST /downloadclient/test "$(jq -c '.[0]' "$d/$kind-client.json")"
done
# Turned off, the indexer that no app of the movies and music wants goes from each, and the cards are in step.
indexer_enabled 3 false
expect "the server reads the Fake indexer turned off" reload_config
for kind in radarr lidarr sonarr; do
  expect "the $kind card is In step once the indexer that has none of its releases is off" wait_until 120 chip_is "$kind" 'In step'
done
expect "the Apps page lists the three apps, each In step" \
  test "$(b_goto "$WEB_URL/settings/apps" > /dev/null; b_eval "Array.from(document.querySelectorAll('#apps > .item')).map((s) => s.querySelector('.item-name').textContent + ':' + s.querySelector('[data-f=status]').textContent).join(' ')")" = 'sonarr:In step radarr:In step lidarr:In step'

# --- the screenshots, with three apps connected
shots=$d
shoot() { # PAGE: tall, so that the three cards are in the picture
  b_viewport 1280 1900 > /dev/null
  b_scheme light > /dev/null
  b_shot "$shots/$1-desktop-light.png" > /dev/null
  b_scheme dark > /dev/null
  b_shot "$shots/$1-desktop-dark.png" > /dev/null
  b_viewport 390 3200 true > /dev/null
  b_shot "$shots/$1-phone-dark.png" > /dev/null
  b_scheme light > /dev/null
  b_shot "$shots/$1-phone-light.png" > /dev/null
  b_viewport 1280 800 > /dev/null
}
shoot apps
expect "the four screenshots of the Apps page were written" test "$(ls "$shots"/apps-*.png | wc -l)" = 4
mkdir -p "$ROOT/target/verify-evidence/m10-apps"
cp "$shots"/apps-*.png "$ROOT/target/verify-evidence/m10-apps/"

# --- disconnecting removes what fusenet made, and only that
for kind in lidarr radarr; do
  index=$([ "$kind" = radarr ] && echo 1 || echo 2)
  expect "disconnecting $kind removes its entries" \
    test "$(post "/settings/apps/$index/disconnect" "was=$kind" | cut -d' ' -f1)" = 303
  expect "$kind has nothing of fusenet's left" \
    test "$(arr "$kind" GET /indexer | jq length)|$(arr "$kind" GET /downloadclient | jq length)" = '0|0'
done
b_goto "$WEB_URL/settings/apps" > /dev/null
b_click "#app-0 button[data-act=disconnect]" > /dev/null
b_confirm
expect "Disconnect in the browser, after its confirmation, leaves the Apps page with no app" \
  b_wait "location.pathname === '/settings/apps' && document.querySelectorAll('#apps .item').length === 0" 90
expect "Sonarr has none of fusenet's entries" \
  test "$(arr sonarr GET /indexer | jq '[.[] | select(.name | endswith("(fusenet)"))] | length')|$(arr sonarr GET /downloadclient | jq '[.[] | select(.name == "fusenet")] | length')" = '0|0'
own_state > "$d/own-after-disconnect.json"
expect "the user's indexer and download client are exactly as they were at the start" cmp -s "$d/own-before.json" "$d/own-after-disconnect.json"
expect "fusenet remembers nothing of any app" test "$(db "SELECT count(*) FROM app_remote")" = 0
expect "no app is in config.toml any more" \
  test "$(python3 -I -c "import tomllib; print(len(tomllib.load(open('$config', 'rb')).get('app', [])))")" = 0
expect "the category made for Sonarr stays, because jobs may be in it" \
  test "$(python3 -I -c "import tomllib; print(sum(1 for c in tomllib.load(open('$config', 'rb'))['category'] if c['name'] == 'shows'))")" = 1

# --- nothing went wrong in the page, and no key leaked
b_problems > "$d/problems.json"
expect "no CSP violation in the Apps page" test "$(jq -c .csp "$d/problems.json")" = '[]'
expect "no script error in the Apps page" test "$(jq -c .errors "$d/problems.json")" = '[]'
expect "no key of an app is in a log, an output or the database of fusenet" \
  sh -c "! grep -rqF -e '$KEY_OF_sonarr' -e '$KEY_OF_radarr' -e '$KEY_OF_lidarr' '$WEB_DIR/fusenet.db'* '$WEB_DIR/logs' '$RUN/web.out' '$RUN/web.err'"
expect "no full or feed key of fusenet's is in a log" \
  sh -c "! grep -rqF -e '$full' -e '$old_full' -e '$feed' -e '$new_feed' '$WEB_DIR/logs' '$RUN/web.out' '$RUN/web.err'"
finish
