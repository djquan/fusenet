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
for part in $PARTS; do
  check "$(unit_of "$part") is active" systemctl --user is-active --quiet "$(unit_of "$part")"
done

check "the demo web service owns its port" owns_port web "$PORT"
check "the demo phone service owns its port" owns_port phone "$PHONE_PORT"
# Another demo may have answered on this address. Send it no credentials.
if [ "$failed" != 0 ]; then echo "RESULT: FAIL"; exit 1; fi

login_form() { curl -s -m 20 "$url/login" | grep_all 'name="password"'; }
check "GET /login shows the password form" login_form
# Follow the login redirect with curl's cookie rules. Sending the token by hand
# would let the check pass even when a browser drops a Secure cookie over HTTP.
jar=$(mktemp) || exit 1
trap 'rm -f "$jar"' EXIT
landing=$(curl -sS -L -m 20 -c "$jar" -o /dev/null -w '%{http_code} %{url_effective}' \
  -H "Origin: $url" --data-urlencode "password=$PASSWORD" "$url/login")
check "the password $PASSWORD opens Home" test "$landing" = "200 $url/"
if [ "$failed" != 0 ]; then echo "RESULT: FAIL"; exit 1; fi
check "a wrong password does not" test -z "$(sign_in "$url" wrong-password)"
page() { curl -s -m 30 -b "$jar" "$url$1"; }
page_has() { page "$1" | grep_all -F "$2"; }
status_of() { curl -s -m 30 -o /dev/null -w '%{http_code}' -b "$jar" "$url$1"; }
# path_of LIST TITLE: the page of a watched show or film, from its link in LIST, /series or /movies.
path_of() { page "$1" | tr '\n' ' ' | grep -o "<a [^>]*href=\"[^\"]*$1/[0-9]*\"[^>]*>$2" | grep -o "$1/[0-9]*" | head -1; }
# part ID: a part of Home, by the end of the id of its section.
part() { page / | tr '\n' ' ' | grep -o "<section id=\"home-$1\".*" | sed 's|</section>.*||'; }
part_has() { part "$1" | grep_all "$2"; }
# state_is PATH WORD: the page of a film says that this is its state.
state_is() { page "$1" | grep 'id="movie-state"' | grep_all ">$2"; }
# told TITLE MESSAGE: a phone was sent a message of this title with this text in it.
told() { jq -e -s --arg title "$1" --arg text "$2" 'any((.title | startswith($title)) and (.message | contains($text)))' "$MESSAGES"; }

# --- Home
downloads() { part_has downloads 'Winter\.Archive.*<progress'; }
check "Home shows the big film as it downloads, within 2 minutes" wait_until 120 downloads
slower() { page /queue | tr '\n' ' ' | grep_all 'Winter\.Archive'; }
check "and so does /queue" slower
check "Home: a season pack arrived as one row" part_has arrived 'The Quiet Coast.*6 episodes'
check "Home: a film arrived, within a minute" wait_until 60 part_has arrived 'The Glass Orchard'
check "Home: The Late Ferry is on next" part_has coming 'The Late Ferry'
check "Home: Night Harbor and Paper Comet Brigade are on this week" part_has coming 'Night Harbor.*Paper Comet Brigade'
check "Home: Ordinary Comets is at home within 7 days" part_has coming 'Ordinary Comets'
check "Home: an episode and a movie are wanted" part_has wanted '1 episode.*1 movie'
check "Home: the Tablet needs attention" wait_until 120 part_has attention 'Tablet: The user key is not valid'

# Follow the actual link so this also catches a query that lost the film's year.
check "Home offers recovery for the failed copy of The Long Field" \
  part_has attention 'The[. ]Long[. ]Field.*Retry.*Search similar.*Dismiss'
similar_films() {
  local link results
  link=$(part attention | grep -o 'href="/search?[^"]*The+Long+Field+2021[^"]*">Search similar' \
    | cut -d '"' -f2 | sed -e 's/&#38;/\&/g' -e 's/&amp;/\&/g') || return 1
  [[ $link == /search\?*'&cat=2000' ]] || return 1
  results=$(curl -fsS -m 30 -b "$jar" -H 'HX-Request: true' "$url$link") || return 1
  [[ $results == *The.Long.Field.2021.1080p* && $results == *The.Long.Field.2021.2160p* ]]
}
check "Search similar lists both replacements for The Long Field" similar_films

# --- shows
check "/series lists Night Harbor" page_has /series 'Night Harbor'
check "/series lists The Quiet Coast" page_has /series 'The Quiet Coast'
check "Night Harbor has its 12 aired episodes in the library" wait_until 60 holds 12 'library/Night Harbor*.mkv'
shows_have() { page "$(path_of /series 'Night Harbor')" | grep_all 'state--have'; }
check "its show page says Have" wait_until 60 shows_have
check "The Quiet Coast has both season packs, 12 episodes, in the library" \
  wait_until 60 holds 12 'library/The Quiet Coast*.mkv'
uk_downloaded() { find "$STATE/library" "$STATE/complete" "$STATE/work" -name 'Night.Harbor.UK*' | grep_all .; }
check "the British Night Harbor was never downloaded" not uk_downloaded
check "/series/add finds Copper & Ash" page_has '/series/add?q=Copper' 'id="hit-3103"'
check "/series/add finds Lanternfield" page_has '/series/add?q=Lanternfield' 'id="hit-3104"'
check "The Late Ferry is numbered by air date" page_has "$(path_of /series 'The Late Ferry')" 'selected>By air date'
check "and has its last five nights" wait_until 60 holds 5 'library/The Late Ferry*.mkv'
check "Paper Comet Brigade is numbered by absolute number" \
  page_has "$(path_of /series 'Paper Comet Brigade')" 'selected>By absolute number'
check "and has its 16 episodes, by season" wait_until 60 holds 4 'library/Paper Comet Brigade*/Season 02/*S02E0[1-4]*.mkv'
check "the first season too" wait_until 60 holds 12 'library/Paper Comet Brigade*/Season 01/*.mkv'

# --- upgrades and Replace
clerks=$(path_of /series 'The Tidewater Clerks')
check "The Tidewater Clerks has 4 episodes at 1080p" holds 4 'library/The Tidewater Clerks*[[]1080p*.mkv'
check "and none at 720p" not holds 1 'library/The Tidewater Clerks*[[]720p*.mkv'
check "their 720p files are in replaced/" holds 4 'library/.fusenet/replaced/*Tidewater Clerks*[[]720p*.mkv'
check "Replace got another file for the first episode" wait_until 60 holds 1 'library/.fusenet/replaced/*Tidewater Clerks*[[]1080p*.mkv'
check "the show has the tick" page_has "$clerks" 'checked> Accept lower until it is found'
check "and Replace on the others, with another release for them" page_has "$clerks" "$clerks/episode/"
second_group() { jq -e '[.[] | select(.title | test("Clerks.*KESTREL|Tin.Moons.*KESTREL"))] | length == 5' "$STATE/catalog/indexer2.json"; }
check "which the second indexer has" second_group

# --- movies
film() { path_of /movies "$1"; }
check "The Glass Orchard is filed" wait_until 60 holds 1 'films/The Glass Orchard*[[]1080p*.mkv'
check "Eleven Tin Moons was at 720p and is at 1080p" wait_until 60 holds 1 'films/Eleven Tin Moons*[[]1080p*.mkv'
check "its 720p file is in replaced/" wait_until 60 holds 1 'films/.fusenet/replaced/*Eleven Tin Moons*[[]720p*.mkv'
check "it has the tick and Replace" page_has "$(film 'Eleven Tin Moons')" "$(film 'Eleven Tin Moons')/replace"
check "The Beekeeper.s Silence was found by its French title" wait_until 60 holds 1 'films/The Beekeeper*Silence*.mkv'
check "The Cartographer.s Wake is in cinemas" state_is "$(film 'The Cartographer[^<]*Wake')" 'In cinemas'
check "/movies/upcoming has Ordinary Comets and A Harvest of Static" \
  test "$(page /movies/upcoming | grep -cE '>(Ordinary Comets|A Harvest of Static) ')" = 2
check "Foundry at Midnight is still wanted" state_is "$(film 'Foundry at Midnight')" 'Wanted'
cam_taken() { find "$STATE/films" "$STATE/complete" "$STATE/work" -name 'Foundry*' | grep_all .; }
check "its cam was never downloaded" not cam_taken
searched() { curl -s -m 30 -b "$jar" -H 'HX-Request: true' "$url/search?q=$1&cat=" | grep_all "$2"; }
check "though the indexer has one" searched Foundry 'HDCAM'
check "/movies/add finds The Long Field" page_has '/movies/add?q=Long+Field' 'id="add-99000009"'
check "/movies/add finds Small Hours in Varga" page_has '/movies/add?q=Varga' 'id="add-99000010"'
check "/movies/add finds Paper Lanterns" page_has '/movies/add?q=Paper' 'id="add-99000008"'
check "the key of TMDB is set" page_has /settings/movies 'name="api_key"'

# --- notifications
check "the phone was sent that The Quiet Coast is ready, in one message" wait_until 120 told 'The Quiet Coast' '12 episodes are ready'
check "and a film" wait_until 120 told 'The Glass Orchard' 'ready'
# A demo restarted with --keep can still have messages from the old HTTPS example.
linked() { jq -e -s 'any(.url // "" | test("^https?://fusenet[.]example/movies/"))' "$MESSAGES"; }
check "its message links to the film at the public address" linked
check "the page of the messages shows them" sh -c "curl -s -m 20 '${PHONE_URL}' | grep -q 'The Glass Orchard'"
check "Settings, Notifications has the Phone and the Tablet" \
  test "$(page /settings/notifications | grep -cE 'id="destination-[01]"')" = 2

# --- the calendar
link=$(page /series/upcoming | grep -o 'http://fusenet[.]example/calendar[.]ics?key=[0-9a-f]*' | head -1)
calendar() { curl -s -m 20 "$url${link#http://fusenet.example}"; }
check "Upcoming has the calendar link" test -n "$link"
check "which has The Late Ferry" sh -c "case '$(calendar | tr -d "\r'" | grep -c 'SUMMARY:The Late Ferry')' in 0 | '') exit 1 ;; esac"
check "and the day Ordinary Comets comes home" sh -c "case '$(calendar | grep -c 'UID:tmdb-99000004-home@fusenet')' in 1) ;; *) exit 1 ;; esac"
check "a wrong key does not open it" test "$(curl -s -m 20 -o /dev/null -w '%{http_code}' "$url/calendar.ics?key=0")" = 401

# --- the rest
check "/queue holds the paused album" page_has /queue 'Marrow.Bay'
check "a film that Search finds has a category to go in" searched Paper 'Goes in movies'
check "/history holds the film" page_has /history 'Paper.Lanterns'
for path in / /queue /search /series /series/wanted /series/upcoming /movies /movies/wanted /movies/upcoming /history \
  /more /system/status /settings/movies /settings/notifications /settings/security; do
  check "$path answers 200" test "$(status_of "$path")" = 200
done

if [ "$failed" = 0 ]; then echo "RESULT: pass"; else echo "RESULT: FAIL"; fi
exit "$failed"
