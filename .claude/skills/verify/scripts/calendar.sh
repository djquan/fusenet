#!/usr/bin/env bash
# Journey: the calendar feed (feature: calendar). A person signs in, watches a show, and copies the
# link of Upcoming. What a calendar does with it is done with curl, which has no cookie: the feed is
# read by the strict reader of iCalendar below, which shares no code with fusenet, and holds the
# episode that airs in 30 days, at its moment, under an id made of TVmaze's. A poll with the ETag is
# answered 304. The key opens nothing else, no other key opens the feed, a new key made on Settings,
# Security closes the old link and ends no session, and neither key is in a log. Needs:
#   scripts/launch.sh --serve --serve-news --serve-tvmaze
# Writes evidence/calendar/ in the run directory.
#
# usage: scripts/calendar.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin calendar

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-calendar.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "${TVMAZE_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-tvmaze" >&2; exit 2; }

d=$RUN/evidence/calendar
mkdir -p "$d"
password=journey-password-calendar
printf '%s\n' "$password" | "$FUSENET" auth set-password --config "$WEB_DIR/config.toml" > "$d/set-password.txt" 2>&1
expect "auth set-password sets the password of the running server" grep -q 'running server reloaded' "$d/set-password.txt"
session=$(curl -si -m 20 -H "Origin: $WEB_URL" --data-urlencode "password=$password" "$WEB_URL/login" |
  sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
expect "a session signs in" test -n "$session"
page() { curl -s -m 30 -b "fusenet_session=$session" "$WEB_URL$1"; }
post() { # PATH field=value...: a form post of the browser's; prints "status redirect"
  local path=$1 args=() field token
  shift
  token=$(page /settings/security | sed -n 's/.*name="csrf" value="\([0-9a-f]*\)".*/\1/p' | head -1)
  for field in "$@"; do args+=(--data-urlencode "$field"); done
  curl -s -m 60 -o /dev/null -w '%{http_code} %{redirect_url}' -b "fusenet_session=$session" -H "Origin: $WEB_URL" \
    --data-urlencode "csrf=$token" "${args[@]}" "$WEB_URL$path"
}
code() { curl -s -m 30 -o /dev/null -w '%{http_code}' "$@"; }

# read_ics FILE: one line for each event, "UID|DTSTART|SUMMARY". Fails on what RFC 5545 forbids: a
# line that does not end in CRLF or is over 75 bytes, a fold inside a character, a TEXT with a bare
# comma or semicolon, an event with no UID or DTSTAMP, or with two of one, and a UID used twice.
read_ics() {
  python3 -I -c 'import re, sys
raw = open(sys.argv[1], "rb").read()
assert raw.endswith(b"\r\n") and raw.count(b"\n") == raw.count(b"\r\n") == raw.count(b"\r")
physical = raw[:-2].split(b"\r\n")
assert all(len(line) <= 75 for line in physical)
[line.decode("utf-8") for line in physical]
lines = raw[:-2].replace(b"\r\n ", b"").decode("utf-8").split("\r\n")
assert lines[0] == "BEGIN:VCALENDAR" and lines[-1] == "END:VCALENDAR"
assert "VERSION:2.0" in lines and any(line.startswith("PRODID:") for line in lines)
event, uids = None, set()
for line in lines[1:-1]:
    name, value = line.split(":", 1)
    if line == "BEGIN:VEVENT":
        assert event is None
        event = {}
    elif line == "END:VEVENT":
        assert re.fullmatch(r"\d{8}T\d{6}Z", event["DTSTAMP"])
        assert event["UID"] not in uids
        uids.add(event["UID"])
        start = next(key for key in event if key.startswith("DTSTART"))
        assert re.fullmatch(r"\d{8}" if "VALUE=DATE" in start else r"\d{8}T\d{6}Z", event[start])
        text = re.sub(r"\\[\;,nN]", "", event["SUMMARY"])
        assert not re.search(r"[\;,]", text), text
        print(event["UID"], event[start], event["SUMMARY"], sep="|")
        event = None
    elif event is not None:
        assert name not in event, name
        event[name] = value
assert event is None' "$1"
}

expect "the show is watched" test "$(post /series/add/1001 resolution=any monitor=all)" = "303 $WEB_URL/series/1"
link_of() { page /series/upcoming | sed -n 's/.*<code class="sr-only" aria-hidden="true">\([^<]*\)<.*/\1/p'; }
link=$(link_of)
key=${link#*key=}
expect "Upcoming has the link of the calendar, at the address the person used" \
  sh -c "case '$link' in '$WEB_URL/calendar.ics?key='????????????????????????????????) ;; *) exit 1 ;; esac"
curl -s -m 30 -D "$d/headers.txt" -o "$d/calendar.ics" "$link"
expect "a client with no cookie gets a calendar" grep -qi '^content-type: text/calendar; charset=utf-8' "$d/headers.txt"
expect "it is iCalendar to a reader that is not fusenet's" read_ics "$d/calendar.ics"
read_ics "$d/calendar.ics" > "$d/events.txt" 2>&1
airs=$(db "SELECT strftime('%Y%m%dT%H%M%SZ', aired, 'unixepoch') FROM episode WHERE number = 2")
expect "it has episode 2, which airs in 30 days, at its moment and with TVmaze's id" \
  grep -qx "tvmaze-$(db 'SELECT tvmaze FROM episode WHERE number = 2')@fusenet|$airs|Show S01E02 .*" "$d/events.txt"

etag=$(sed -n 's/^etag: *\(.*\)\r$/\1/Ip' "$d/headers.txt")
expect "a poll with the ETag is answered 304" test "$(code -H "If-None-Match: $etag" "$link")" = 304

expect "without the key it is 401" test "$(code "$WEB_URL/calendar.ics")" = 401
expect "the API key does not open it" test "$(code "$WEB_URL/calendar.ics?key=$(web_key)")" = 401
expect "the calendar key opens no page" test "$(code -H "X-Api-Key: $key" "$WEB_URL/queue?key=$key&apikey=$key")" = 303
expect "nor the API" sh -c "curl -s -m 20 '$WEB_URL/api?mode=queue&output=json&apikey=$key' | grep -q 'API Key Incorrect'"
expect "nor the feeds" sh -c "curl -s -m 20 '$WEB_URL/newznab/api?t=caps&apikey=$key' | grep -q '<error code=\"100\"'"

expect "Security makes a new key" test "$(post /settings/security/rotate/calendar | cut -d' ' -f1)" = 303
expect "the old link is closed" test "$(code "$link")" = 401
expect "the session goes on" test "$(code -b "fusenet_session=$session" "$WEB_URL/queue")" = 200
new=$(link_of)
expect "the new link is another, and opens the feed" test "$new" != "$link" -a "$(code "$new")" = 200
expect "neither key is in a log or an output of the server" \
  sh -c "! grep -rqF -e '$key' -e '${new#*key=}' '$WEB_DIR/logs' '$RUN/web.out' '$RUN/web.err'"
rm -f "$d/headers.txt"
finish
