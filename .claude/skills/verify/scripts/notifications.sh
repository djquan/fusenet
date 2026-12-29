#!/usr/bin/env bash
# Journey: a phone is told of an episode, on the real binary (feature: notifications). A person signs
# in and adds a destination on Settings, Notifications, whose Test arrives, and a second one with a
# wrong key. A watched show's episode is downloaded and filed; the server is killed before it could
# say so and started again, and the phone is told once, with a link to the show. The destination with
# the wrong key is asked for once, shows under Needs attention and on its row, and is mended there. A
# download that nothing watches for is told of to the one that asked for that. No key is in a page, a
# log or an address. Everything goes to the fake Pushover: [pushover] url is its address. Needs:
#   PAYLOAD="Show.S01E01.1080p.WEB.h264-FUSE.mkv:300000" scripts/launch.sh --serve --serve-news --serve-indexer --serve-tvmaze --serve-pushover
# Writes evidence/notifications/ in the run directory.
#
# usage: scripts/notifications.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin notifications

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-notifications.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${PUSHOVER_PORT:-0}" != 0 ] && [ "${TVMAZE_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-indexer --serve-tvmaze --serve-pushover" >&2; exit 2; }

d=$RUN/evidence/notifications
mkdir -p "$d"
config=$WEB_DIR/config.toml
site=https://fusenet.example
episode=$WEB_COMPLETE/series/'Show (2013)'/'Season 01'/'Show (2013) - S01E01 - Episode 1 [1080p WEB-DL].mkv'
grep -q "^url = \"http://127.0.0.1:$PUSHOVER_PORT\"" "$config" || { echo "[pushover] url is not the fake's" >&2; exit 2; }

password=journey-password-notifications
printf '%s\n' "$password" | "$FUSENET" auth set-password --config "$config" > "$d/set-password.txt" 2>&1
expect "auth set-password sets the password of the running server" grep -q 'running server reloaded' "$d/set-password.txt"
awk -v line="public_url = \"$site\"" '{ print } $0 == "[web]" { print line }' "$config" > "$config.edit" && cat "$config.edit" > "$config"
rm -f "$config.edit"
expect "the settings say where a phone reaches fusenet" test "$(reload_web)" = 200

session=$(curl -si -m 20 -H "Origin: $WEB_URL" --data-urlencode "password=$password" "$WEB_URL/login" |
  sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
expect "a session signs in" test -n "$session"
page() { curl -s -m 30 -b "fusenet_session=$session" "$WEB_URL$1"; }
token() { page /settings/notifications | sed -n 's/.*name="csrf" value="\([0-9a-f]*\)".*/\1/p' | head -1; }
post() { # PATH field=value...: a form post of the browser's; prints "status redirect", and the page goes to $d/answer.html
  local path=$1 args=() field
  shift
  for field in "$@"; do args+=(--data-urlencode "$field"); done
  curl -s -m 60 -o "$d/answer.html" -w '%{http_code} %{redirect_url}' -b "fusenet_session=$session" -H "Origin: $WEB_URL" \
    --data-urlencode "csrf=$(token)" "${args[@]}" "$WEB_URL$path"
}
messages() { jq -c "$1" "$PUSHOVER_MESSAGES"; }
told() { [ "$(messages "select(.title == \"$1\")" | wc -l)" -ge 1 ]; }

# --- the page, and a Test through what the form holds
page /settings/notifications > "$d/page-fresh.html"
expect "Settings, Notifications offers Add Pushover, with its form open and no destination" \
  sh -c "grep -q '>Add Pushover</summary>' '$d/page-fresh.html' && ! grep -q '<li class=\"item' '$d/page-fresh.html'"
status=$(post /settings/notifications/test "user_key=$PUSHOVER_TOKEN" "app_token=$PUSHOVER_TOKEN")
expect "a Test with the wrong user key says so, and nothing is written" \
  sh -c "[ '$status' = '200 ' ] && grep -q 'The user key is not valid.' '$d/answer.html' && ! grep -q '^\[\[notify\]\]' '$config'"
status=$(post /settings/notifications/test "user_key=$PUSHOVER_USER" "app_token=$PUSHOVER_TOKEN")
expect "a Test with both keys says Sent." grep -q '>Sent.<' "$d/answer.html"
wait_until 10 told fusenet
expect "and one message arrived" test "$(lines_of "$PUSHOVER_MESSAGES")" = 1

# --- two destinations, the second with a key that is wrong
expect "a destination is added" \
  test "$(post /settings/notifications/add name=Phone "user_key=$PUSHOVER_USER" "app_token=$PUSHOVER_TOKEN" episode=on failed=on unresolved_only=on attention=on)" \
  = "303 $WEB_URL/settings/notifications?saved=1#destination-0"
page /settings/notifications > "$d/page-quiet.html"
expect "only unresolved failures is saved for the phone" grep -q 'name="unresolved_only" value="on" checked' "$d/page-quiet.html"
expect "and a second, whose user key is wrong" \
  test "$(post /settings/notifications/add name=Tablet "user_key=$PUSHOVER_TOKEN" "app_token=$PUSHOVER_TOKEN" device=phone episode=on finished=on)" \
  = "303 $WEB_URL/settings/notifications?saved=1#destination-1"
expect "the file has both, with their kinds" \
  sh -c "[ \"\$(grep -c '^\[\[notify\]\]' '$config')\" = 2 ] && grep -qF 'events = [\"episode\", \"finished\"]' '$config'"

# --- an episode is downloaded and filed, and the server dies before it could say so
post '/series/add/1001' resolution=1080p monitor=all > /dev/null
wait_until 180 test -f "$episode"
expect "the episode's video is in the library" test -f "$episode"
untold() { test "$(db "SELECT count(*) FROM notice_event WHERE topic LIKE 'series:%' AND routed IS NULL")" = 1; }
wait_until 20 untold
expect "that it is ready was written down, and nobody was told yet" \
  sh -c "[ \"\$(wc -l < '$PUSHOVER_MESSAGES')\" -eq 1 ]"
kill -KILL "$(cat "$RUN/web.pid")"
start_web
expect "the server is killed and started again" wait_web_ready
wait_until 90 told Show
messages 'select(.title == "Show")' > "$d/episode.json"
expect "the phone is told once: S01E01 Episode 1 is ready, with a link to the show" \
  jq -e -s --arg site "$site" 'length == 1 and .[0].message == "S01E01 Episode 1 is ready" and (.[0].url | startswith($site + "/series/1#episode-"))' "$d/episode.json"

# --- the destination that cannot be reached
trouble() { page /system/status | grep -q 'Tablet: The user key is not valid.'; }
wait_until 60 trouble
page /system/status > "$d/status-trouble.html"
expect "Needs attention says that the user key of Tablet is not valid, with a link to it" \
  sh -c "grep -q 'Tablet: The user key is not valid.' '$d/status-trouble.html' && grep -q '/settings/notifications#destination-1' '$d/status-trouble.html'"
page /settings/notifications > "$d/page-trouble.html"
expect "and so does its row" grep -q 'data-f="trouble">The user key is not valid.<' "$d/page-trouble.html"
expect "its message was tried once and given up" \
  test "$(db "SELECT tries, error FROM notice_message WHERE destination = 'Tablet'")" = '1|The user key is not valid.'
expect "the right key is saved, and the token stays behind its mask" \
  test "$(post /settings/notifications/1/save was=Tablet name=Tablet "user_key=$PUSHOVER_USER" 'app_token=**********' device=phone finished=on)" \
  = "303 $WEB_URL/settings/notifications?saved=1#destination-1"
expect "Needs attention says nothing of it any more" sh -c "! curl -s -m 30 -b 'fusenet_session=$session' '$WEB_URL/system/status' | grep -q 'Tablet:'"
post /settings/notifications/1/test was=Tablet where=row > /dev/null
expect "and its Test arrives, on its device" \
  sh -c "wait=0; until jq -e -s 'any(.title == \"fusenet\" and .device == \"phone\")' '$PUSHOVER_MESSAGES'; do wait=\$((wait + 1)); [ \$wait -lt 50 ] || exit 1; sleep 0.2; done"

# --- a download that nothing watches for
curl -s -m 30 -F "name=@$NZB;filename=Holiday.nzb" "$WEB_URL/api?mode=addfile&output=json&apikey=$(web_key)" > "$d/addfile.json"
expect "a job is added" jq -e .status "$d/addfile.json"
wait_until 120 told 'A download finished'
messages 'select(.title == "A download finished")' > "$d/finished.json"
expect "the destination that wants other downloads is told of it, and the other is not" \
  jq -e -s 'length == 1 and .[0].message == "Holiday" and .[0].device == "phone"' "$d/finished.json"
expect "the episode was still told of once" test "$(messages 'select(.title == "Show")' | wc -l)" = 1
cp "$PUSHOVER_MESSAGES" "$d/messages.json"

# --- a link opens the exact job after sign-in, with no credentials in the URL
job=$(jq -r '.nzo_ids[0]' "$d/addfile.json")
path="/history?job=$job#job-$job"
expect "the notification offers the job, with no key or token" \
  jq -e --arg url "$site$path" '.url == $url and .url_title == "Review download"' "$d/finished.json"
next=$(jq -nr --arg path "$path" '$path | @uri')
expect "the review link still requires a session and remembers the job" \
  test "$(curl -s -m 30 -o /dev/null -w '%{http_code} %{redirect_url}' "$WEB_URL/history?job=$job")" = "303 $WEB_URL/login?next=$next"
expect "signing in returns to the job and its open panel" \
  test "$(curl -s -m 30 -o /dev/null -w '%{http_code} %{redirect_url}' -H "Origin: $WEB_URL" --data-urlencode "password=$password" --data-urlencode "next=$path" "$WEB_URL/login")" = "303 $WEB_URL$path"
page "$path" > "$d/page-history.html"
expect "the job details are open" grep -q 'class="entry-panel" open' "$d/page-history.html"

# --- quiet hours, a daily digest and a temporary snooze on one destination
saved="303 $WEB_URL/settings/notifications?saved=1#destination-1"
expect "the tablet can wait until morning for one digest" \
  test "$(post /settings/notifications/1/save was=Tablet name=Tablet 'user_key=**********' 'app_token=**********' device=phone finished=on quiet_start=22:30 quiet_end=06:00 digest_at=08:00)" = "$saved"
expect "an eight-hour snooze is saved" test "$(post /settings/notifications/1/snooze was=Tablet hours=8)" = "$saved"
page /settings/notifications > "$d/page-snoozed.html"
expect "the snooze is visible" grep -q 'Snoozed until' "$d/page-snoozed.html"
expect "the digest time survives the snooze" grep -q 'digest_at" value="08:00"' "$d/page-snoozed.html"
expect "the tablet can resume" test "$(post /settings/notifications/1/snooze was=Tablet hours=0)" = "$saved"

# --- the daily check catches up today and leaves both videos alone
copy="$(dirname "$episode")/Show.S01E01.2160p.mkv"
cp "$episode" "$copy"
sha256sum "$episode" "$copy" > "$d/library.sha256"
expect "schedule a daily check at midnight UTC" test "$(post /system/library/schedule at=00:00 | cut -d' ' -f1)" = 303
checked() { page /system/library > "$d/page-library.html" && grep -q 'Possible duplicates · 1' "$d/page-library.html"; }
expect "the check reports the two copies" wait_until 60 checked
page /system/status > "$d/page-attention.html"
expect "Needs attention links to the daily check" grep -q '/system/library#daily' "$d/page-attention.html"
expect "the check did not change either video" sha256sum --check "$d/library.sha256"
expect "the subscribed phone hears about the check" wait_until 90 told 'Library check'
messages 'select(.title == "Library check")' > "$d/library.json"
expect "the check alert links to the report and includes no file path" \
  jq -e -s --arg site "$site" 'length == 1 and .[0].url == ($site + "/system/library#daily") and .[0].url_title == "Review files" and (.[0].message | contains("/") | not)' "$d/library.json"
cp "$PUSHOVER_MESSAGES" "$d/messages.json"
expect "turn the checks off" test "$(post /system/library/schedule at=00:00 disable=yes | cut -d' ' -f1)" = 303
page /system/status > "$d/page-check-off.html"
expect "the daily alert disappears" sh -c "! grep -q '/system/library#daily' '$d/page-check-off.html'"

# --- turned off, deleted, and no key anywhere
expect "a destination is turned off" test "$(post /settings/notifications/0/off was=Phone)" = "303 $WEB_URL/settings/notifications?done=off&name=Phone#destination-0"
expect "and deleted" sh -c "[ '$(post /settings/notifications/0/delete was=Phone | cut -d' ' -f1)' = 303 ] && [ \"\$(grep -c '^\[\[notify\]\]' '$config')\" = 1 ]"
page /settings/notifications > "$d/page-after.html"
expect "no key is in a page, the log, an output or the database" \
  sh -c "! grep -rqF -e '$PUSHOVER_TOKEN' -e '$PUSHOVER_USER' '$d'/page-*.html '$d/status-trouble.html' '$WEB_DIR/logs' '$RUN/web.out' '$RUN/web.err' '$WEB_DIR/fusenet.db'*"
finish
