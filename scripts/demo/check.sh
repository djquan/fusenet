#!/usr/bin/env bash
# Checks a running demo the way the operator's phone sees it: through the Tailscale URL (or the URL
# given), signed in with the demo password. Prints one PASS or FAIL line per check and exits 1 on a
# failure.
#
# usage: scripts/demo/check.sh [URL]
set -uo pipefail
# grep that reads all of its input: -q stops at the first match, and pipefail then takes the broken
# pipe of what writes to it for a failure.
grep_all() { grep "$@" > /dev/null; }
. "$(dirname "$0")/common.sh"

url=${1:-$URL}
url=${url%/}
failed=0
check() { # DESCRIPTION COMMAND...
  local what=$1
  shift
  if "$@" > /dev/null 2>&1; then echo "PASS  $what"; else echo "FAIL  $what"; failed=1; fi
}
not() { ! "$@"; }
wait_until() { # SECONDS COMMAND...
  local end=$((SECONDS + $1))
  shift
  until "$@" > /dev/null 2>&1; do
    [ "$SECONDS" -ge "$end" ] && return 1
    sleep 1
  done
}

for part in $PARTS; do
  check "$(unit_of "$part") is active" systemctl --user is-active --quiet "$(unit_of "$part")"
done

login_form() { curl -s -m 20 "$url/login" | grep_all 'name="password"'; }
check "GET /login shows the password form" login_form
sign_in() { # PASSWORD: prints the session cookie it gets, if any
  curl -si -m 20 -H "Origin: $url" --data-urlencode "password=$1" "$url/login" |
    sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1
}
cookie=$(sign_in "$PASSWORD")
check "the password $PASSWORD signs in" test -n "$cookie"
check "a wrong password does not" test -z "$(sign_in wrong-password)"
page() { curl -s -m 30 -b "fusenet_session=$cookie" "$url$1"; }
page_has() { page "$1" | grep_all -F "$2"; }
status_of() { curl -s -m 30 -o /dev/null -w '%{http_code}' -b "fusenet_session=$cookie" "$url$1"; }
# videos SHOW: how many videos the library holds of the show.
videos() { find "$STATE/library" -path "$STATE/library/$1 (*" -name '*.mkv' | wc -l; }
at_least() { [ "$(videos "$1")" -ge "$2" ]; }
shows_have() { page "/series/$1" | grep_all 'state--have'; }

check "/series lists Night Harbor" page_has /series 'Night Harbor'
check "/series lists The Quiet Coast" page_has /series 'The Quiet Coast'
check "Night Harbor has its 12 aired episodes in the library within 2 minutes" wait_until 120 at_least 'Night Harbor' 12
check "its show page says Have" wait_until 60 shows_have 1
check "The Quiet Coast has both season packs, 12 episodes, in the library within 2 minutes" \
  wait_until 120 at_least 'The Quiet Coast' 12
uk_downloaded() { find "$STATE/library" "$STATE/complete" "$STATE/work" -name 'Night.Harbor.UK*' | grep_all .; }
check "the British Night Harbor was never downloaded" not uk_downloaded
check "/queue holds the paused album" page_has /queue 'Marrow.Bay'
check "/history holds the film" page_has /history 'Paper.Lanterns'
check "/series/add finds Copper & Ash" page_has '/series/add?q=Copper' 'id="hit-3103"'
check "/series/add finds Lanternfield" page_has '/series/add?q=Lanternfield' 'id="hit-3104"'
check "/series/wanted, /series/upcoming and /search answer 200" \
  test "$(status_of /series/wanted) $(status_of /series/upcoming) $(status_of '/search')" = "200 200 200"

if [ "$failed" = 0 ]; then echo "RESULT: pass"; else echo "RESULT: FAIL"; fi
exit "$failed"
