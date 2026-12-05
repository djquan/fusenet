#!/usr/bin/env bash
# Journey: the UI of `fusenet serve` in a real browser, against the real binary and a real news
# server (feature: serve-ui, plan M8). Headless Chrome, driven over the DevTools protocol by
# crates/fusenet-cli/tests/browser/drive.mjs (Node 22, no packages):
#   - the login form signs in and lands on the Queue page, which has the six-entry navigation and
#     no CSP violation or script error;
#   - four jobs added through the SABnzbd API show as rows in the API's order, one of them named
#     `<img src=x onerror="window.__xss=1">`, which is text in the DOM: no img, no inline script,
#     nothing ran;
#   - the running job's bar, percent and speed move on the page, and so does the speed readout;
#   - the buttons act (pause, resume, move to the bottom, delete with files, pause and resume the
#     whole queue) and the API agrees;
#   - the Queue page in desktop and phone width, light and dark, is saved as a PNG;
#   - Log out everywhere sends the browser to the login, and a session made with curl is dead too.
# A machine with no Chrome or no Node 22 says SKIP. Needs:
#   PAYLOAD="a-big.bin:6000000 b-mid.bin:1000000 c-mid.bin:1000000" scripts/launch.sh --part-size 100000 --serve --serve-news --slow 100000
# (four connections of 100 kB/s each: the big file is 15 s of downloading, so the page watches it
# move). Writes evidence/serve-ui/ in the run directory: result.txt, the screenshots
# queue-<desktop|phone>-<light|dark>.png, browser.txt.
#
# usage: scripts/serve-ui.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
. "$here/browser.sh"
use_run "${1:-}"
begin serve-ui

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-ui.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }
expect "this run serves the three files of the post (a-big.bin, b-mid.bin, c-mid.bin)" \
  test "$(ls "$RUN/payload" | tr '\n' ' ')" = 'a-big.bin b-mid.bin c-mid.bin '

d=$RUN/evidence/serve-ui
mkdir -p "$d"
if ! browser_start 1280 800 light 2> "$d/browser-start.txt"; then
  echo "SKIP  there is no browser to drive: $(cat "$d/browser-start.txt")" | tee -a "$RESULT"
  finish
fi
trap browser_stop EXIT
echo "browser: $BROWSER_VERSION" > "$d/browser.txt"

key=$(web_key)
password=journey-password-1
config=$WEB_DIR/config.toml
printf '%s\n' "$password" | "$FUSENET" auth set-password --config "$config" > "$d/set-password.txt" 2>&1
expect "auth set-password sets the password of the running server" grep -q 'running server reloaded' "$d/set-password.txt"

# --- four NZBs: each file of the post, and a copy of the last with another hash
nzb_of_file() { awk -v n="$1" '/<\/nzb>/ { next } /<file / { i++ } i == 0 || i == n { print } END { print "</nzb>" }' "$RUN/post.nzb"; }
nzb_of_file 1 > "$RUN/a.nzb"
nzb_of_file 2 > "$RUN/b.nzb"
nzb_of_file 3 > "$RUN/c.nzb"
sed 's#</nzb>#<!-- a copy with its own hash --></nzb>#' "$RUN/c.nzb" > "$RUN/d.nzb"
add() { # NAME FILE CATEGORY PRIORITY: adds the NZB and prints the id
  curl -s -m 20 -H "X-Api-Key: $key" -F "name=@$RUN/$2.nzb;filename=x.nzb;type=application/x-nzb" \
    --form-string "nzbname=$1" "$WEB_URL/api?mode=addfile&cat=$3&priority=$4&output=json" | jq -r '.nzo_ids[0] // empty'
}
HOSTILE='<img src=x onerror="window.__xss=1">'
queue_ids() { sab mode=queue | jq -r '[.queue.slots[].nzo_id] | join(",")'; }
status_of() { sab mode=queue | jq -r --arg id "$1" '.queue.slots[] | select(.nzo_id == $id) | .status'; }
dom_ids() { b_eval "Array.from(document.querySelectorAll('#queue > li')).map((e) => e.id.slice(4)).join(',')"; }
row() { echo "document.querySelector('#job-$1')"; }

# --- the login form
expect "the login page loads" b_goto "$WEB_URL/login"
expect "the stylesheet applies to it (the login column is 24rem wide)" \
  test "$(b_eval "getComputedStyle(document.querySelector('.gate')).maxWidth")" = 384px
b_eval "document.querySelector('#password').value = '$password'; document.querySelector('form').requestSubmit(); true" > /dev/null
expect "the right password lands on the Queue page" b_wait "location.pathname === '/' && document.querySelector('h1').textContent === 'Queue'" 15
expect "its title is Queue - fusenet" test "$(b_eval 'document.title')" = 'Queue - fusenet'
expect "the navigation has Queue, History, Search, Indexers, Settings and System, Queue marked" \
  test "$(b_eval "Array.from(document.querySelectorAll('.nav a')).map((a) => a.textContent + (a.getAttribute('aria-current') ? '*' : '')).join(' ')")" = 'Queue* History Search Indexers Settings System'

# --- four jobs
a=$(add 'The.Expanse.S06E03.1080p.WEB-DL.DDP5.1.H.264-NTb' a tv 0)
c=$(add 'Radiohead - In Rainbows (2007) [FLAC]' c music 0)
bb=$(add 'Dune.Part.Two.2024.2160p.UHD.BluRay.REMUX.HDR.HEVC.Atmos-FraMeSToR' b movies 1)
h=$(add "$HOSTILE" d tv 0)
expect "four jobs were added" test -n "$a" -a -n "$bb" -a -n "$c" -a -n "$h"
wait_dom() { b_wait "document.querySelectorAll('#queue > li').length === 4" 15; }
expect "four rows are on the page" wait_dom
expect "their order is the API's" test "$(dom_ids)" = "$(queue_ids)"

# --- a hostile name is text
expect "the hostile name is the row's text, as it was typed" \
  test "$(b_eval "document.querySelector('#job-$h [data-f=name]').textContent")" = "$HOSTILE"
expect "no img was made of it" test "$(b_eval "document.querySelectorAll('img').length")" = 0
expect "the page has no script with a body" test "$(b_eval "Array.from(document.scripts).filter((s) => !s.src).length")" = 0
expect "nothing ran: window.__xss is not set" test "$(b_eval 'String(window.__xss)')" = undefined

# --- live progress
bar() { b_eval "$(row "$a").querySelector('progress').value"; }
expect "the running job is Downloading on the page" test "$(b_eval "$(row "$a").querySelector('[data-f=status]').textContent")" = Downloading
first=$(bar)
expect "its bar moves while the page watches" b_wait "$(row "$a").querySelector('progress').value > $first" 20
expect "its percent, speed and time left are text" \
  test "$(b_eval "$(row "$a").querySelector('[data-f=pct]').textContent.endsWith('%') && $(row "$a").querySelector('[data-f=speed]').textContent.endsWith('/s') && $(row "$a").querySelector('[data-f=eta]').textContent.includes(':')")" = true
expect "the speed readout is not 0 B/s" test "$(b_eval "document.querySelector('#queue-readouts [data-f=speed]').textContent")" != '0 B/s'

# --- buttons
b_click "#job-$c button[data-post\$='/pause']" > /dev/null
expect "the row says Paused" b_wait "$(row "$c").querySelector('[data-f=status]').textContent === 'Paused'" 10
expect "and the API says so" test "$(status_of "$c")" = Paused

# --- the screenshots, with a job running, one paused, one High, one hostile
shots=$d
b_viewport 1280 800 > /dev/null
b_scheme light > /dev/null
b_shot "$shots/queue-desktop-light.png" > /dev/null
b_scheme dark > /dev/null
b_shot "$shots/queue-desktop-dark.png" > /dev/null
b_viewport 390 844 true > /dev/null
b_shot "$shots/queue-phone-dark.png" > /dev/null
b_scheme light > /dev/null
b_shot "$shots/queue-phone-light.png" > /dev/null
b_viewport 1280 800 > /dev/null
expect "the four screenshots were written" \
  test "$(ls "$shots"/queue-*.png | wc -l)" = 4

b_click "#job-$c button[data-post\$='/resume']" > /dev/null
expect "Resume puts it back: Queued" b_wait "$(row "$c").querySelector('[data-f=status]').textContent === 'Queued'" 10
expect "and the API agrees" test "$(status_of "$c")" = Queued

b_click "#job-$h button[data-menu]" > /dev/null
b_click "#row-menu button[data-act='move/last']" > /dev/null
expect "Move to the bottom puts the hostile job last on the page" \
  b_wait "document.querySelector('#queue > li:last-child').id === 'job-$h'" 15
expect "and last in the API's queue" test "$(queue_ids | awk -F, '{ print $NF }')" = "$h"
expect "the page and the API have the same order" test "$(dom_ids)" = "$(queue_ids)"

b_click "#job-$h button[data-menu]" > /dev/null
b_click "#row-menu button[data-act='delete/files']" > /dev/null
expect "Delete the job and its files (the browser says yes) takes the row off the page" b_wait "$(row "$h") === null" 10
expect "and the job out of the API's queue" test -z "$(status_of "$h")"

b_click "#queue-controls button[hx-post\$='/queue/pause']" > /dev/null
expect "Pause pauses the whole queue: the page says so" b_wait "document.querySelector('#queue-controls .state--paused') !== null" 10
expect "and so does the API" test "$(sab mode=queue | jq -r .queue.paused)" = true
b_click "#queue-controls button[hx-post\$='/queue/resume']" > /dev/null
expect "Resume takes it off" b_wait "document.querySelector('#queue-controls .state--paused') === null" 10
expect "and the API's queue runs again" test "$(sab mode=queue | jq -r .queue.paused)" = false

# --- the page after the job finished: the row leaves the queue by itself
expect "the big job finishes, and its row leaves the page" b_wait "$(row "$a") === null" 90
expect "it is in the history as Completed" test "$(sab 'mode=history&limit=5' | jq -r --arg id "$a" '.history.slots[] | select(.nzo_id == $id) | .status')" = Completed

# --- log out everywhere
second=$(curl -si -m 20 -H "Origin: $WEB_URL" -d "password=$password" "$WEB_URL/login" | sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
expect "a second session, made with curl, works" test "$(curl -s -m 20 -o /dev/null -w '%{http_code}' -b "fusenet_session=$second" "$WEB_URL/queue")" = 200
b_click '.account summary' > /dev/null
b_click "form[action\$='/logout/everywhere'] button" > /dev/null
expect "Log out everywhere sends the browser to the login" b_wait "location.pathname === '/login'" 15
expect "the session made with curl is dead too" \
  test "$(curl -s -m 20 -o /dev/null -w '%{http_code} %{redirect_url}' -b "fusenet_session=$second" "$WEB_URL/queue")" = "303 $WEB_URL/login"

# --- nothing went wrong in the page
b_problems > "$d/problems.json"
expect "no CSP violation in any page of the journey" test "$(jq -c .csp "$d/problems.json")" = '[]'
expect "no script error in any page of the journey" test "$(jq -c .errors "$d/problems.json")" = '[]'
expect "the only console errors are the stream's 401 once the session ended" \
  test "$(jq -r '[.console[] | select(contains("status of 401") | not)] | length' "$d/problems.json")" = 0
finish
