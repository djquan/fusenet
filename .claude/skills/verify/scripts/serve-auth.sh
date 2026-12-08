#!/usr/bin/env bash
# Journey: `fusenet serve` makes its own config on a first run, prints a setup token, refuses
# everyone without a key or a session, takes the setup form to a running engine without a
# restart, logs in, and has its password and keys changed from a shell (feature: serve-auth).
# Needs:
#   scripts/launch.sh --serve
# `--serve` starts `fusenet serve` with no config file, on a free loopback port, beside the test
# NNTP server, which this journey gives it as the news server through /setup. Writes
# evidence/serve-auth-*/ in the run directory. The journey ends by stopping the server with
# SIGTERM, so run cleanup after it as usual.
#
# usage: scripts/serve-auth.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-auth

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-auth.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve" >&2; exit 2; }

config=$WEB_DIR/config.toml
log=$WEB_DIR/logs/fusenet.log
web_pid=$(cat "$RUN/web.pid")
mode_of() { stat -c %a "$1" 2> /dev/null || stat -f %Lp "$1"; }
status_of() { sed -n '1s/^HTTP\/[0-9.]* \([0-9]*\).*/\1/p' "$RUN/evidence/$1/stdout.txt"; }
body_of() { sed '1,/^\r\{0,1\}$/d' "$RUN/evidence/$1/stdout.txt"; }
header_of() { sed -n "s/^$2: *//Ip" "$RUN/evidence/$1/stdout.txt" | tr -d '\r' | head -1; }
get() { # label, curl args...
  local label=$1
  shift
  "$here/capture.sh" "serve-auth-$label" -- curl -si -m 20 "$@" > /dev/null
}
key_of() { sed -n "s/^$1 = \"\\(.*\\)\"/\\1/p" "$config" | head -1; }
is() { [ "$(status_of "serve-auth-$1")" = "$2" ]; }
body_is() { [ "$(body_of "serve-auth-$1")" = "$2" ]; }
body_has() { body_of "serve-auth-$1" | grep -q "$2"; }
json_is() { [ "$(body_of "serve-auth-$1" | jq -c "$2")" = "$3" ]; }
has_hash() { grep -qF 'password_hash = "pbkdf2-sha256$600000$' "$config"; }
cookie_has() { printf '%s' "$cookie_line" | grep -q "$1"; }
status_json() { curl -s -m 20 -H "X-Api-Key: $(key_of api_key)" "$WEB_URL/native/v1/status"; }

# --- the first run
token=$(sed -n 's/^fusenet: setup token: \([0-9a-f]\{32\}\)$/\1/p' "$WEB_OUT")
expect "stdout has the setup token, 32 hex characters, on its own line" test -n "$token"
expect "stdout has the token once" test "$(grep -c "$token" "$WEB_OUT")" = 1
expect "the log file has the token once, on a line of its own" \
  test "$(grep -c "$token" "$log")" = 1 -a "$(grep -cx "fusenet: setup token: $token" "$log")" = 1
expect "the config file was made, mode 600" test "$(mode_of "$config")" = 600
expect "the data directory is mode 700" test "$(mode_of "$WEB_DIR")" = 700
expect "the log file is mode 600 and its directory 700" \
  test "$(mode_of "$log")" = 600 -a "$(mode_of "$WEB_DIR/logs")" = 700
expect "the database is mode 600" test "$(mode_of "$WEB_DIR/fusenet.db")" = 600
expect "the three keys were made, 32 characters each" \
  test "$(key_of api_key | wc -c)" -eq 33 -a "$(key_of nzb_key | wc -c)" -eq 33 -a "$(key_of feed_key | wc -c)" -eq 33
expect "the file has the default categories tv, movies and music" \
  test "$(grep -c '^name = "\(tv\|movies\|music\)"' "$config")" = 3
full=$(key_of api_key)
nzb=$(key_of nzb_key)
feed=$(key_of feed_key)

# --- who is refused, and in whose words
get ping "$WEB_URL/ping"
get version "$WEB_URL/api?mode=version"
get auth-none "$WEB_URL/api?mode=auth"
get auth-bad "$WEB_URL/api?mode=auth&key=wrong"
get auth-nzb "$WEB_URL/api?mode=auth&key=$nzb"
get queue-none "$WEB_URL/api?mode=queue"
get queue-wrong "$WEB_URL/api?mode=queue&apikey=wrong"
get queue-nzb "$WEB_URL/api?mode=queue&apikey=$nzb"
get queue-feed "$WEB_URL/api?mode=queue&apikey=$feed"
get addurl-nzb "$WEB_URL/api?mode=addurl&apikey=$nzb"
get addurl-nzb-header -H "X-Api-Key: $nzb" "$WEB_URL/api?mode=addurl"
get queue-full "$WEB_URL/api?mode=queue&apikey=$full"
get queue-full-header -H "X-Api-Key: $full" "$WEB_URL/api?mode=queue"
get queue-full-bearer -H "Authorization: Bearer $full" "$WEB_URL/api?mode=queue"
get v1-none "$WEB_URL/api/v1/system/status"
get v1-full -H "X-Api-Key: $full" "$WEB_URL/api/v1/system/status"
get feed-none "$WEB_URL/newznab/api?t=caps"
get feed-feed "$WEB_URL/newznab/api?t=caps&apikey=$feed"
get feed-nzb "$WEB_URL/newznab/api?t=caps&apikey=$nzb"
expect "/ping answers with no key" body_is ping '{"status":"OK"}'
expect "mode=version answers with no key: 4.5.0, with fusenet's own version beside it" \
  json_is version '[.version, (.fusenet_version | length > 0)]' '["4.5.0",true]'
expect "mode=auth with no key says apikey, as SABnzbd does" body_is auth-none '{"auth":"apikey"}'
expect "mode=auth with a wrong key says badkey" body_is auth-bad '{"auth":"badkey"}'
expect "mode=auth with the NZB key says nzbkey" body_is auth-nzb '{"auth":"nzbkey"}'
expect "mode=queue with no key: 403 API Key Required" is queue-none 403
expect "mode=queue with no key: the body is API Key Required" body_is queue-none 'API Key Required'
expect "mode=queue with no key: content type text/html;charset=utf-8" \
  test "$(header_of serve-auth-queue-none content-type)" = 'text/html;charset=utf-8'
expect "mode=queue with a wrong key: 403 API Key Incorrect" body_is queue-wrong 'API Key Incorrect'
expect "mode=queue with the NZB key: 403 API Key Incorrect" body_is queue-nzb 'API Key Incorrect'
expect "mode=queue with the feed key: 403 API Key Incorrect" body_is queue-feed 'API Key Incorrect'
expect "mode=addurl with the NZB key as apikey= opens level 1" is addurl-nzb 200
expect "mode=addurl with the NZB key in X-Api-Key does not" body_is addurl-nzb-header 'API Key Incorrect'
expect "mode=queue with the full key as apikey=, X-Api-Key and Bearer: 200 each" \
  test "$(status_of serve-auth-queue-full)$(status_of serve-auth-queue-full-header)$(status_of serve-auth-queue-full-bearer)" = 200200200
expect "/api/v1 with no key: 401 and no body" test "$(status_of serve-auth-v1-none)" = 401 -a -z "$(body_of serve-auth-v1-none)"
expect "/api/v1 with the full key is past the key check" test "$(status_of serve-auth-v1-full)" != 401
expect "a Newznab feed with no key: 401 with error 100" test "$(status_of serve-auth-feed-none)" = 401
expect "a Newznab feed with no key: the body is error 100" body_has feed-none 'code="100"'
expect "a Newznab feed with the NZB key: 401" is feed-nzb 401
expect "a Newznab feed with the feed key is past the key check" test "$(status_of serve-auth-feed-feed)" != 401

# --- a request with no mode is SABnzbd's, and a missing mode needs the full key
get nomode-none "$WEB_URL/api?output=json&foo=bar"
get nomode-wrong "$WEB_URL/api?output=json&apikey=wrong"
get nomode-nzb "$WEB_URL/api?output=json&apikey=$nzb"
get nomode-full "$WEB_URL/api?output=json&apikey=$full"
expect "no mode and no key: 403 API Key Required" body_is nomode-none 'API Key Required'
expect "no mode and a wrong key: 403 API Key Incorrect" body_is nomode-wrong 'API Key Incorrect'
expect "no mode and the NZB key: 403 API Key Incorrect" body_is nomode-nzb 'API Key Incorrect'
expect "no mode and the full key: not implemented, as 4.5.4 says" \
  body_is nomode-full '{"status":false,"error":"not implemented"}'

# --- SABnzbd's own view, before there is a news server
get cats-before "$WEB_URL/api?mode=get_cats&apikey=$full"
get fullstatus-before "$WEB_URL/api?mode=fullstatus&skip_dashboard=1&apikey=$full"
expect "get_cats lists the default category first, then tv, movies and music" \
  json_is cats-before .categories '["*","tv","movies","music"]'
expect "fullstatus lists no news server yet" json_is fullstatus-before .status.servers '[]'
expect "fullstatus names the running process" json_is fullstatus-before .status.pid "$web_pid"

# --- the Host check, before any password
get host-evil-setup -H 'Host: evil.example.com' "$WEB_URL/setup"
get host-evil-root -H 'Host: evil.example.com' "$WEB_URL/"
get host-short -H 'Host: tower' "$WEB_URL/setup"
get host-key -H 'Host: sonarr.example.com' "$WEB_URL/api?mode=queue&apikey=$full"
get host-version -H 'Host: fusenet.example' "$WEB_URL/api?mode=version"
get host-ping -H 'Host: fusenet.example' "$WEB_URL/ping"
expect "a foreign Host on /setup: 403" is host-evil-setup 403
expect "a foreign Host on /: 403" is host-evil-root 403
expect "the refusal names the host and where Settings adds it" body_has host-evil-setup 'add <code>evil.example.com</code> in Settings, Security, Names fusenet answers to\.'
expect "a Host with no dot reaches /setup" is host-short 200
expect "a key-authenticated call with any Host answers" is host-key 200
expect "mode=version and /ping with any Host answer" test "$(status_of serve-auth-host-version)$(status_of serve-auth-host-ping)" = 200200

# --- every UI route goes to /setup, and /setup sets nothing without the token
get root "$WEB_URL/"
get queue-page "$WEB_URL/queue"
expect "/ goes to /setup" test "$(status_of serve-auth-root)" = 303 -a "$(header_of serve-auth-root location)" = /setup
expect "/queue goes to /setup" test "$(header_of serve-auth-queue-page location)" = /setup
get setup-no-token -d "password=a-long-password-1&confirm=a-long-password-1&work_dir=$WEB_DIR/w&complete_dir=$WEB_DIR/c" "$WEB_URL/setup"
get setup-wrong-token -d "setup_token=00000000000000000000000000000000&password=a-long-password-1&confirm=a-long-password-1&work_dir=$WEB_DIR/w&complete_dir=$WEB_DIR/c" "$WEB_URL/setup"
expect "/setup without the token: 403" is setup-no-token 403
expect "/setup with a wrong token: 403" is setup-wrong-token 403
expect "no password is set after those" test "$(status_json | jq -r .auth.password_set)" = false
expect "no folder was made by them" test ! -e "$WEB_DIR/w"
expect "the engine is not running yet" test "$(status_json | jq -r .engine.running)" = false

# --- the setup form, with the test server as the news server
password=a-long-password-1
setup_fields=(--data-urlencode "setup_token=$token" --data-urlencode "password=$password" --data-urlencode "confirm=$password"
  --data-urlencode "server_host=127.0.0.1" --data-urlencode "server_port=$PORT" --data-urlencode "server_username=$USER_NAME"
  --data-urlencode "server_password=$USER_PASSWORD" --data-urlencode "work_dir=$WEB_DIR/downloads/incomplete"
  --data-urlencode "complete_dir=$WEB_DIR/downloads/complete")
stats_idle
auth_before=$(counter auth_successes)
get setup-test "${setup_fields[@]}" --data-urlencode "action=test" "$WEB_URL/setup"
stats_idle
expect "Test says the news server accepted the login" body_has setup-test 'Connected and logged in'
expect "the news server counted that login" test "$(( $(counter auth_successes) - auth_before ))" -ge 1
expect "Test saved nothing" test "$(status_json | jq -r .auth.password_set)" = false
get setup-save "${setup_fields[@]}" --data-urlencode "action=save" "$WEB_URL/setup"
expect "saving: 303 to /" test "$(status_of serve-auth-setup-save)" = 303 -a "$(header_of serve-auth-setup-save location)" = /
cookie_line=$(sed -n 's/^set-cookie: *//Ip' "$RUN/evidence/serve-auth-setup-save/stdout.txt" | tr -d '\r' | head -1)
session=$(printf '%s' "$cookie_line" | sed -n 's/^fusenet_session=\([0-9a-f]*\);.*/\1/p')
expect "saving signs the user in with a 64 character session cookie" test "${#session}" = 64
expect "the cookie is HttpOnly" cookie_has HttpOnly
expect "the cookie is SameSite=Strict" cookie_has SameSite=Strict
expect "the cookie has Path=/" cookie_has 'Path=/'
expect "the cookie is not Secure over plain HTTP" test "$(printf '%s' "$cookie_line" | grep -c Secure)" = 0
expect "the server is the same process, still running: no restart" kill -0 "$web_pid"
expect "the log shows one start" test "$(grep -c ' starting ' "$log")" = 1
status_json > "$RUN/evidence/serve-auth-status-after-setup.json"
s=$RUN/evidence/serve-auth-status-after-setup.json
expect "the engine is running now" test "$(jq -r .engine.running "$s")" = true
expect "the engine's server is the one from the form" test "$(jq -c .engine.servers "$s")" = '["127.0.0.1"]'
expect "tv, movies and music are the categories" test "$(jq -c .categories "$s")" = '["tv","movies","music"]'
expect "the password is set" test "$(jq -r .auth.password_set "$s")" = true
expect "the folders were made" test -d "$WEB_DIR/downloads/incomplete" -a -d "$WEB_DIR/downloads/complete"
expect "the file holds a password hash" has_hash
expect "the file does not hold the password" test "$(grep -c "$password" "$config")" = 0
expect "the setup page is gone" test "$(curl -s -o /dev/null -w '%{http_code} %{redirect_url}' "$WEB_URL/setup")" = "303 $WEB_URL/"

# --- SABnzbd through the running server, with the engine up
get cats "$WEB_URL/api?mode=get_cats&apikey=$full"
get fullstatus "$WEB_URL/api?mode=fullstatus&skip_dashboard=1&apikey=$full"
get fullstatus-nzb "$WEB_URL/api?mode=fullstatus&apikey=$nzb"
get get-config "$WEB_URL/api?mode=get_config&apikey=$full"
get get-config-feed -H "X-Api-Key: $feed" "$WEB_URL/api?mode=get_config"
get version-prefix "$WEB_URL/sabnzbd/api/?mode=version"
expect "get_cats: 200, JSON, the default category then tv, movies and music" \
  test "$(status_of serve-auth-cats)" = 200 -a "$(header_of serve-auth-cats content-type)" = 'application/json;charset=UTF-8' \
  -a "$(body_of serve-auth-cats | jq -c .categories)" = '["*","tv","movies","music"]'
expect "fullstatus lists the news server from the form, active" \
  json_is fullstatus '[.status.servers[] | [.servername, .serveractive]]' '[["127.0.0.1",true]]'
expect "fullstatus names the two folders the form gave" \
  json_is fullstatus '[.status.downloaddir, .status.completedir]' "[\"$WEB_DIR/downloads/incomplete\",\"$WEB_DIR/downloads/complete\"]"
expect "fullstatus names the same process as before: no restart" json_is fullstatus .status.pid "$web_pid"
expect "fullstatus gives the full key its own api key" json_is fullstatus .status.apikey "\"$full\""
expect "fullstatus with the NZB key is 403 and shows no key" \
  test "$(status_of serve-auth-fullstatus-nzb)" = 403 -a "$(body_of serve-auth-fullstatus-nzb | grep -c -e "$full" -e "$nzb")" = 0
expect "get_config shows the full key api_key and nzb_key, and the folders, as Mylar and Sonarr read them" \
  json_is get-config '[.config.misc.api_key, .config.misc.nzb_key, .config.misc.download_dir, .config.misc.complete_dir]' \
  "[\"$full\",\"$nzb\",\"$WEB_DIR/downloads/incomplete\",\"$WEB_DIR/downloads/complete\"]"
expect "get_config lists the news server, with no password in clear" \
  test "$(body_of serve-auth-get-config | jq -c '[.config.servers[].host]')" = '["127.0.0.1"]' \
  -a "$(body_of serve-auth-get-config | grep -c "$USER_PASSWORD")" = 0
expect "get_config with the feed key is 403" test "$(status_of serve-auth-get-config-feed)" = 403
expect "/sabnzbd/api/ answers the version too, where 4.5.4 would 404" \
  test "$(status_of serve-auth-version-prefix)" = 200 -a "$(body_of serve-auth-version-prefix | jq -r .version)" = 4.5.0

# --- the login
get home-session -b "fusenet_session=$session" "$WEB_URL/"
get home-none "$WEB_URL/"
get login-page "$WEB_URL/login"
get login-wrong -d 'password=not-the-password' "$WEB_URL/login"
get login-right -d "password=$password" "$WEB_URL/login"
get host-evil-after -H 'Host: evil.example.com' "$WEB_URL/"
expect "/ with the session: 200 and is the Queue page, with its navigation" \
  sh -c "[ \"$(status_of serve-auth-home-session)\" = 200 ] && grep -q '<title>Queue - fusenet</title>' '$RUN/evidence/serve-auth-home-session/stdout.txt' && [ \"\$(grep -c 'aria-label=\"Main\"' '$RUN/evidence/serve-auth-home-session/stdout.txt')\" = 1 ]"
expect "the Queue page carries the page's CSP, with no inline script or style" \
  sh -c "grep -qi \"^content-security-policy: default-src 'self'; script-src 'self'; frame-ancestors 'self'; base-uri 'none'; form-action 'self'; object-src 'none'\" '$RUN/evidence/serve-auth-home-session/stdout.txt' && ! grep -q ' style=' '$RUN/evidence/serve-auth-home-session/stdout.txt'"
expect "/ with no session goes to /login" test "$(header_of serve-auth-home-none location)" = /login
expect "/login is a page" is login-page 200
expect "a wrong password: 401 and no cookie" test "$(status_of serve-auth-login-wrong)" = 401 -a -z "$(header_of serve-auth-login-wrong set-cookie)"
expect "a wrong password says how to reset it" body_has login-wrong 'If you forgot it, run fusenet auth set-password on the server\.'
expect "the right password: 303 and a cookie" \
  test "$(status_of serve-auth-login-right)" = 303 -a -n "$(header_of serve-auth-login-right set-cookie)"
expect "with a password set, a foreign Host reaches the login, not a 403" \
  test "$(status_of serve-auth-host-evil-after)" = 303 -a "$(header_of serve-auth-host-evil-after location)" = /login
csrf=$(body_of serve-auth-home-session | sed -n 's/.*name="csrf" value="\([0-9a-f]*\)".*/\1/p' | head -1)
expect "the page carries the visitor's CSRF token, 64 hex characters" test "${#csrf}" = 64
get logout-no-token -b "fusenet_session=$session" -X POST "$WEB_URL/logout"
get home-after-refused-logout -b "fusenet_session=$session" "$WEB_URL/"
expect "a logout with no token is refused with 403 and the session lives on" \
  test "$(status_of serve-auth-logout-no-token)" = 403 -a "$(status_of serve-auth-home-after-refused-logout)" = 200
get logout-foreign-origin -b "fusenet_session=$session" -H 'Origin: http://evil.example.com' -d "csrf=$csrf" "$WEB_URL/logout"
expect "a logout from another site is refused even with the token" is logout-foreign-origin 403
get logout -b "fusenet_session=$session" -d "csrf=$csrf" -X POST "$WEB_URL/logout"
get home-after-logout -b "fusenet_session=$session" "$WEB_URL/"
expect "logout with the token takes the cookie away" test "$(header_of serve-auth-logout set-cookie | grep -c 'Max-Age=0')" = 1
expect "the session is dead after logout" test "$(header_of serve-auth-home-after-logout location)" = /login
expect "a logout goes to the login with bye=1, which says so" \
  test "$(header_of serve-auth-logout location)" = '/login?bye=1'
get login-bye "$WEB_URL/login?bye=1"
expect "/login?bye=1 says You are logged out." body_has login-bye 'You are logged out\.'
expect "the login is the password field and says no more" test "$(body_of serve-auth-login-bye | grep -c 'class="hint"')" = 0

# A page asked for with no session is asked for again after the login, and nothing else is
get next-page "$WEB_URL/settings/downloads?apikey=$full"
expect "/settings/downloads with no session goes to the login with next, and no query" \
  test "$(header_of serve-auth-next-page location)" = '/login?next=%2Fsettings%2Fdownloads'
get next-login -b "fusenet_session=$session" "$WEB_URL/login?next=%2Fsettings%2Fdownloads"
expect "to a browser whose session ended, the login says why it is there and carries the page" \
  sh -c "grep -q 'Your login ended' '$RUN/evidence/serve-auth-next-login/stdout.txt' && grep -q 'name=\"next\" value=\"/settings/downloads\"' '$RUN/evidence/serve-auth-next-login/stdout.txt'"
get next-first "$WEB_URL/login?next=%2Fsettings%2Fdownloads"
expect "to a browser with no cookie, it carries the page and says nothing of a login that ended" \
  sh -c "! grep -q 'Your login ended' '$RUN/evidence/serve-auth-next-first/stdout.txt' && grep -q 'name=\"next\" value=\"/settings/downloads\"' '$RUN/evidence/serve-auth-next-first/stdout.txt'"
get next-right -H "Origin: $WEB_URL" --data-urlencode "password=$password" --data-urlencode next=/settings/downloads "$WEB_URL/login"
get next-evil -H "Origin: $WEB_URL" --data-urlencode "password=$password" --data-urlencode next=//evil.example/x "$WEB_URL/login"
expect "the right password with a next goes to that page" test "$(header_of serve-auth-next-right location)" = /settings/downloads
expect "a next that names another site goes to the Queue" test "$(header_of serve-auth-next-evil location)" = /
login_cookie=$(header_of serve-auth-next-right set-cookie | sed -n 's/^fusenet_session=\([0-9a-f]*\);.*/\1/p')
get settings-root -b "fusenet_session=$login_cookie" -H 'Accept: text/html' "$WEB_URL/settings"
get queue-slash -b "fusenet_session=$login_cookie" -H 'Accept: text/html' "$WEB_URL/queue/"
get unknown-page -b "fusenet_session=$login_cookie" -H 'Accept: text/html' "$WEB_URL/nothing-here"
expect "/settings goes to /settings/servers and /queue/ to /queue" \
  test "$(header_of serve-auth-settings-root location)" = /settings/servers -a "$(status_of serve-auth-queue-slash)" = 308 -a "$(header_of serve-auth-queue-slash location)" = /queue
expect "an address that is no page is a styled Not found for a browser" \
  sh -c "[ \"\$(sed -n '1s/^HTTP\/[0-9.]* \([0-9]*\).*/\1/p' '$RUN/evidence/serve-auth-unknown-page/stdout.txt')\" = 404 ] && grep -q '<h1>Not found</h1>' '$RUN/evidence/serve-auth-unknown-page/stdout.txt'"

# Log out everywhere ends every session, and the stream of one of them
login_session() { curl -si -m 20 -d "password=$password" "$WEB_URL/login" | sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1; }
token_of() { curl -s -m 20 -b "fusenet_session=$1" "$WEB_URL/queue" | sed -n 's/.*name="csrf" value="\([0-9a-f]*\)".*/\1/p' | head -1; }
s1=$(login_session)
s2=$(login_session)
t1=$(token_of "$s1")
get everywhere -b "fusenet_session=$s1" -d "csrf=$t1" "$WEB_URL/logout/everywhere"
get s1-after -b "fusenet_session=$s1" "$WEB_URL/"
get s2-after -b "fusenet_session=$s2" "$WEB_URL/"
expect "Log out everywhere: 303 to the login and the cookie taken away" \
  test "$(status_of serve-auth-everywhere)" = 303 -a "$(header_of serve-auth-everywhere location)" = '/login?bye=1' -a "$(header_of serve-auth-everywhere set-cookie | grep -c 'Max-Age=0')" = 1
expect "it ended the session that asked, and the other one too" \
  test "$(header_of serve-auth-s1-after location)" = /login -a "$(header_of serve-auth-s2-after location)" = /login
expect "the password still logs in" test -n "$(login_session)"

# A session ends 30 days after it was last used, and the row goes
s3=$(login_session)
age_session() { python3 -I -c 'import hashlib, sqlite3, sys, time
token, days = sys.argv[2], int(sys.argv[3])
connection = sqlite3.connect(sys.argv[1], timeout=10)
connection.execute("UPDATE session SET last_seen = ? WHERE token_hash = ?", (int(time.time()) - days * 86400, hashlib.sha256(token.encode()).digest()))
connection.commit()' "$WEB_DIR/fusenet.db" "$1" "$2"; }
age_session "$s3" 29
get s3-29-days -b "fusenet_session=$s3" "$WEB_URL/"
age_session "$s3" 31
get s3-31-days -b "fusenet_session=$s3" "$WEB_URL/"
expect "a session idle 29 days is still good" is s3-29-days 200
expect "one idle 31 days is not: the login" test "$(header_of serve-auth-s3-31-days location)" = /login
expired_rows_gone() { [ "$(db "SELECT COUNT(*) FROM session WHERE last_seen < strftime('%s','now') - 30 * 86400")" = 0 ]; }
expect "and its row is removed from the database" wait_until 10 expired_rows_gone

# --- a second server on the same data directory
"$here/capture.sh" serve-auth-second -- "$FUSENET" serve --config "$config" --listen 127.0.0.1:1
d=$RUN/evidence/serve-auth-second
expect "a second fusenet serve on the data directory exits 2" exit_is "$d" 2
expect "and names the holder's pid" grep -q "another fusenet (pid $web_pid) is using the data directory" "$d/stderr.txt"

# --- fusenet auth, against the running server
session2=$(curl -si -m 20 -d "password=$password" "$WEB_URL/login" | sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
new_password=another-long-password-2
"$here/capture.sh" serve-auth-set-password -- sh -c "printf '%s\n' '$new_password' | '$FUSENET' auth set-password --config '$config'"
d=$RUN/evidence/serve-auth-set-password
expect "auth set-password: exit 0 and the running server reloaded" \
  sh -c "[ \$(cat $d/exit-code.txt) = 0 ] && grep -q 'the running server reloaded' $d/stderr.txt"
get login-old -d "password=$password" "$WEB_URL/login"
get login-new -d "password=$new_password" "$WEB_URL/login"
get home-old-session -b "fusenet_session=$session2" "$WEB_URL/"
expect "the old password no longer works" is login-old 401
expect "the new one does" is login-new 303
expect "every session ended" test "$(header_of serve-auth-home-old-session location)" = /login
"$here/capture.sh" serve-auth-rotate-key -- "$FUSENET" auth rotate-key --config "$config"
d=$RUN/evidence/serve-auth-rotate-key
new_key=$(tr -d '\n' < "$d/stdout.txt")
expect "auth rotate-key prints a new 32 character key and exits 0" test "${#new_key}" = 32 -a "$(cat "$d/exit-code.txt")" = 0
get old-key "$WEB_URL/api?mode=queue&apikey=$full"
get new-key "$WEB_URL/api?mode=queue&apikey=$new_key"
expect "the old key is refused at once" body_is old-key 'API Key Incorrect'
expect "the new key is accepted" is new-key 200

# --- SIGHUP takes a hand edit
printf '\n[[category]]\nname = "by-hand"\n' >> "$config"
kill -HUP "$web_pid"
found=no
for _ in $(seq 50); do
  if curl -s -m 20 -H "X-Api-Key: $new_key" "$WEB_URL/native/v1/status" | jq -e '.categories | index("by-hand")' > /dev/null; then found=yes; break; fi
  sleep 0.1
done
expect "SIGHUP reloads the file: the hand-made category is there" test "$found" = yes

# --- what the files say
expect "the log never shows a key or a password" \
  sh -c "! grep -q -e '$full' -e '$new_key' -e '$nzb' -e '$feed' -e '$password' -e '$new_password' -e '$USER_PASSWORD' '$log' '$WEB_ERR' '$WEB_OUT'"
expect "the setup token is in the log only once still" test "$(grep -c "$token" "$log")" = 1

# --- a graceful stop
kill -TERM "$web_pid"
for _ in $(seq 100); do kill -0 "$web_pid" 2> /dev/null || break; sleep 0.1; done
expect "SIGTERM stops the server" test ! -d "/proc/$web_pid" -o "$(ps -p "$web_pid" -o stat= 2> /dev/null | tr -d ' ')" = ""
expect "the log says it stopped" grep -q ' stopped' "$log"
expect "the port is closed" sh -c "! curl -s -m 2 '$WEB_URL/ping'"
finish
