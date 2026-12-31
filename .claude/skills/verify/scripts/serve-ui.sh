#!/usr/bin/env bash
# Journey: the UI of `fusenet serve` in a real browser, against the real binary and a real news
# server (feature: serve-ui, plan M8). Headless Chrome, driven over the DevTools protocol by
# crates/fusenet-cli/tests/browser/drive.mjs (Node 22, no packages):
#   - the login form signs in and lands on Home, whose five parts are each a heading and 0, with the
#     eight-entry navigation of a wide page and no CSP violation or script error;
#   - Home shows the job that downloads with a bar that moves, on a wide page and on a phone, where the
#     navigation ends in More, whose page has History, Settings and System;
#   - four jobs added through the SABnzbd API show as rows in the API's order, one of them named
#     `<img src=x onerror="window.__xss=1">`, which is text in the DOM: no img, no inline script,
#     nothing ran;
#   - the running job's bar, percent and speed move on the page, and so does the speed readout;
#   - the buttons act (pause, resume, move to the bottom, delete with files, pause and resume the
#     whole queue) and the API agrees;
#   - the Queue page in desktop and phone width, light and dark, is saved as a PNG;
#   - Add NZB is the primary control and Add by link is behind a disclosure; two files chosen in
#     the picker (one gzip) and a non-NZB are answered line by line as text, the jobs arrive with
#     no reload, a file dropped on the page is added, and the page is saved as a PNG with the
#     results, with the drop state and with the link open;
#   - the History page lists the finished jobs as the API does, a failed job with its message, a
#     hostile name as text, a job that finishes arrives with no reload, the filters change the
#     list and the address in place, Retry, Archive and Delete with files act as the API's calls
#     do, and the page is saved as a PNG in desktop and phone width, light and dark;
#   - Log out everywhere sends the browser to the login, and a session made with curl is dead too.
# A machine with no Chrome or no Node 22 says SKIP. Needs:
#   PAYLOAD="a-big.bin:6000000 b-mid.bin:1000000 c-mid.bin:1000000" scripts/launch.sh --part-size 100000 --serve --serve-news --slow 100000
# (four connections of 100 kB/s each: the big file is 15 s of downloading, so the page watches it
# move). Writes evidence/serve-ui/ in the run directory: result.txt, the screenshots
# queue-<desktop|phone>-<light|dark>.png, upload-<desktop|phone>-<light|dark>.png, upload-drop.png,
# upload-link.png and history-<desktop|phone>-<light|dark>.png, browser.txt.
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
# The page puts the job that downloads on top, whatever the dispatcher's order is; the rest follows the API.
queue_ids() { sab mode=queue | jq -r '[.queue.slots | sort_by(.status != "Downloading") | .[].nzo_id] | join(",")'; }
status_of() { sab mode=queue | jq -r --arg id "$1" '.queue.slots[] | select(.nzo_id == $id) | .status'; }
dom_ids() { b_eval "Array.from(document.querySelectorAll('#queue > li')).map((e) => e.id.slice(4)).join(',')"; }
row() { echo "document.querySelector('#job-$1')"; }

# --- the login form
expect "the login page loads" b_goto "$WEB_URL/login"
expect "the stylesheet applies to it (the login column is 24rem wide)" \
  test "$(b_eval "getComputedStyle(document.querySelector('.gate')).maxWidth")" = 384px
b_eval "document.querySelector('#password').value = '$password'; document.querySelector('form').requestSubmit(); true" > /dev/null
expect "the right password lands on Home" b_wait "location.pathname === '/' && document.querySelector('h1').textContent === 'Home'" 15
expect "its title is Home - fusenet" test "$(b_eval 'document.title')" = 'Home - fusenet'
tabs() { b_eval "Array.from(document.querySelectorAll('.nav a')).filter((a) => a.checkVisibility()).map((a) => a.firstChild.textContent + (a.getAttribute('aria-current') ? '*' : '')).join(' ')"; }
expect "the navigation has Home, Queue, Search, Series, Movies, History, Settings and System, Home marked" \
  test "$(tabs)" = 'Home* Queue Search Series Movies History Settings System'
parts() { b_eval "Array.from(document.querySelectorAll('.home-head')).map((h) => h.textContent).join(', ')"; }
expect "each part of an empty Home is its heading and 0" \
  test "$(parts)" = 'Downloads 0, Needs attention 0, Arrived 0, Coming 0, Wanted 0'
expect "and has no row" test "$(b_eval "document.querySelectorAll('.home li').length")" = 0
b_click '.home-head a[href="/more/upcoming"]' > /dev/null
expect "Coming opens the week for both Series and Movies" \
  b_wait "document.querySelector('#coming-week') && document.querySelector('.list-head .count').textContent === 'Next 7 days · 0' && document.querySelector('a[href=\"/series/upcoming\"]') && !!document.querySelector('a[href=\"/movies/upcoming\"]')" 15
expect "Home opens again" b_goto "$WEB_URL/"

# --- four jobs
a=$(add 'Paper.Comets.S06E03.1080p.WEB-DL.DDP5.1.H.264-FUSE' a tv 0)
c=$(add 'The Paper Lanterns - Quiet Rooms (2007) [FLAC]' c music 0)
bb=$(add 'Glass.Harbor.Part.Two.2024.2160p.UHD.BluRay.REMUX.HDR.HEVC.Atmos-FUSE' b movies 1)
h=$(add "$HOSTILE" d tv 0)
expect "four jobs were added" test -n "$a" -a -n "$bb" -a -n "$c" -a -n "$h"
expect "Home counts them with no reload, and lists the one that downloads" \
  b_wait "document.querySelector('#home-downloads .count').textContent === '4' && document.querySelector('#home-downloads li')?.id === 'job-$a'" 30
expect "its bar moves" b_wait "document.querySelector('#job-$a progress').value > 0" 30
b_shot "$d/home-desktop.png" > /dev/null
b_viewport 360 740 true > /dev/null
expect "a phone's navigation ends in More" test "$(tabs)" = 'Home* Queue Search Series Movies More'
b_shot "$d/home-phone.png" > /dev/null
b_click '.nav a[href="/more"]' > /dev/null
expect "More lists History, Settings and System" \
  b_wait "Array.from(document.querySelectorAll('.places a')).map((a) => a.textContent).join(' ') === 'History Settings System'" 15
b_viewport 1280 800 > /dev/null
expect "the Queue page loads" b_goto "$WEB_URL/queue"
wait_dom() { b_wait "document.querySelectorAll('#queue > li').length === 4" 15; }
expect "four rows are on the page" wait_dom
expect "their order is the API's" test "$(dom_ids)" = "$(queue_ids)"
b_click '#queue-status summary' > /dev/null
b_click '#queue-status [data-state=active]' > /dev/null
expect "Active shows just the downloading job and keeps the filter in the address" \
  b_wait "location.search === '?status=active' && document.querySelectorAll('#queue > li:not([hidden])').length === 1 && !$(row "$a").hidden" 15
b_click '#queue-status summary' > /dev/null
b_click '#queue-status [data-state=""]' > /dev/null
expect "All statuses brings the four rows back" \
  b_wait "location.search === '' && document.querySelectorAll('#queue > li:not([hidden])').length === 4" 15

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
expect "its speed becomes a rate once the engine has measured two seconds of fetching" \
  b_wait "$(row "$a").querySelector('[data-f=speed]').textContent.endsWith('/s')" 20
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

# --- Add NZB: the file is the first thing to add, and a link is behind a disclosure
expect "Add NZB is the Queue page's primary button" \
  test "$(b_eval "document.getElementById('add-pick').textContent + ' ' + document.getElementById('add-pick').className")" = 'Add NZB btn btn--primary'
expect "the link field is behind Link or options, closed" test "$(b_eval "document.querySelector('.add-link').open")" = false
up=$RUN/upload
mkdir -p "$up"
sed 's#</nzb>#<!-- upload one --></nzb>#' "$RUN/c.nzb" > "$up/Upload.One.nzb"
sed 's#</nzb>#<!-- upload two --></nzb>#' "$RUN/c.nzb" | gzip -c > "$up/Upload.Two.nzb.gz"
sed 's#</nzb>#<!-- upload three --></nzb>#' "$RUN/c.nzb" > "$up/Dropped.nzb"
printf 'not an nzb\n' > "$up/notes.txt"
notice() { b_eval "document.getElementById('notice-text').textContent"; }
b_eval "window.__marker = 'same page'; true" > /dev/null
b_files '#add-file' "$(jq -nc --arg d "$up" '[$d + "/Upload.One.nzb", $d + "/Upload.Two.nzb.gz", $d + "/notes.txt"]')" > /dev/null
expect "one notice says how many of the three files were added" \
  b_wait "document.getElementById('notice-text').textContent === '2 added, 1 is not an NZB file'" 30
upload_lines_ok() {
  local got
  got=$(b_eval "Array.from(document.querySelectorAll('#upload-answers li')).map((e) => e.textContent).join('|')")
  printf '%s\n' "$got" > "$d/upload-results.txt"
  test "$got" = 'notes.txt is not an NZB file.'
}
expect "the text file is refused with its reason, behind 'Show 1 problem'" upload_lines_ok
upload_ids() { sab mode=queue | jq -r '[.queue.slots[] | select(.filename | startswith("Upload.") or . == "Dropped") | .nzo_id] | join(",")'; }
expect "the API's queue has the two jobs, named by their files without the extensions" \
  test "$(sab mode=queue | jq -r '[.queue.slots[].filename | select(startswith("Upload."))] | sort | join(",")')" = 'Upload.One,Upload.Two'
expect "their rows arrive on the page with no reload" \
  b_wait "document.querySelectorAll('#queue > li').length === 6 && window.__marker === 'same page'" 20
expect "the page and the API have the same order" test "$(dom_ids)" = "$(queue_ids)"
expect "the picker is empty again" test "$(b_eval "document.getElementById('add-file').files.length")" = 0
settled_shot() { # PATH: a screenshot taken once the colours have stopped changing after a switch of scheme
  b_wait "document.getAnimations().length === 0" 10 > /dev/null
  b_shot "$1" > /dev/null
}
b_viewport 1280 800 > /dev/null
b_scheme light > /dev/null
settled_shot "$shots/upload-desktop-light.png"
b_scheme dark > /dev/null
settled_shot "$shots/upload-desktop-dark.png"
b_viewport 390 844 true > /dev/null
settled_shot "$shots/upload-phone-dark.png"
b_scheme light > /dev/null
settled_shot "$shots/upload-phone-light.png"
b_viewport 1280 800 > /dev/null

b_drag dragEnter "$(jq -nc --arg d "$up" '[$d + "/Dropped.nzb"]')" > /dev/null
expect "a file dragged over the page raises the drop state" b_wait "!document.getElementById('drop-hint').hidden" 10
settled_shot "$shots/upload-drop.png"
b_drag drop "$(jq -nc --arg d "$up" '[$d + "/Dropped.nzb"]')" > /dev/null
expect "a file dropped on the page is added, and the drop state ends" \
  b_wait "document.getElementById('drop-hint').hidden && document.getElementById('notice-text').textContent === '1 NZB added'" 20
expect "its row arrives too" b_wait "document.querySelectorAll('#queue > li').length === 7" 20

b_click '.add-link > summary' > /dev/null
expect "Link or options opens the link field" b_wait "document.getElementById('add-url').checkVisibility()" 10
settled_shot "$shots/upload-link.png"
b_click '.add-link > summary' > /dev/null
expect "and closes it" b_wait "!document.querySelector('.add-link').open" 10

sab "mode=queue&name=delete&value=$(upload_ids)" > /dev/null
expect "the three uploaded jobs are deleted again" b_wait "document.querySelectorAll('#queue > li').length === 4" 20
expect "and the API agrees" test -z "$(upload_ids)"
b_eval "document.getElementById('upload-answers').replaceChildren(); true" > /dev/null

b_click "#job-$h button[data-menu]" > /dev/null
b_click "#row-menu button[data-act='move/last']" > /dev/null
expect "Move to the bottom puts the hostile job last on the page" \
  b_wait "document.querySelector('#queue > li:last-child').id === 'job-$h'" 15
expect "and last in the API's queue" test "$(queue_ids | awk -F, '{ print $NF }')" = "$h"
expect "the page and the API have the same order" test "$(dom_ids)" = "$(queue_ids)"

b_click "#job-$h button[data-menu]" > /dev/null
b_click "#row-menu button[data-act='delete']" > /dev/null
b_decline
expect "Delete asks first, and No keeps the row and the job" \
  test "$(b_eval "$(row "$h") !== null")" = true -a -n "$(status_of "$h")"
b_click "#job-$h button[data-menu]" > /dev/null
b_click "#row-menu button[data-act='delete']" > /dev/null
b_confirm
expect "Delete (and Yes in the dialog) takes the row and what it downloaded off the page" b_wait "$(row "$h") === null" 10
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

# --- the History page
missing_nzb() { # TAG: an NZB whose articles the news server does not have, so that its job ends Failed
  cat <<NZB
<?xml version="1.0" encoding="UTF-8"?>
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb"><file poster="a@b.test" date="1" subject="$1 - &quot;$1.bin&quot; yEnc (1/1)"><groups><group>alt.binaries.test</group></groups><segments><segment bytes="1000" number="1">$1.1@x.test</segment></segments></file></nzb>
NZB
}
missing_nzb gone1 > "$RUN/e.nzb"
e=$(add 'Missing.Articles.2024.1080p-GRP' e tv 0)
h2=$(add "$HOSTILE" e tv 0)
expect "two jobs with articles the server lacks were added" test -n "$e" -a -n "$h2"
history_status() { sab "mode=history&limit=0&nzo_ids=$1" | jq -r '.history.slots[0].status // empty'; }
both_failed() { [ "$(history_status "$e")$(history_status "$h2")" = FailedFailed ]; }
expect "both end Failed in the API's history" wait_until 60 both_failed
hist_ids() { sab "mode=history&limit=0&$1" | jq -r '[.history.slots[].nzo_id] | join(",")'; }
hist_dom() { b_eval "Array.from(document.querySelectorAll('#history > li')).map((e) => e.id.slice(4)).join(',')"; }
hrow() { echo "document.querySelector('#job-$1')"; }

expect "the History page loads" b_goto "$WEB_URL/history"
expect "its heading is History and its title History - fusenet" \
  test "$(b_eval "document.querySelector('h1').textContent + ' / ' + document.title")" = 'History / History - fusenet'
expect "History is the entry of the navigation that is marked" \
  test "$(b_eval "document.querySelector('.nav a[aria-current]').textContent")" = History
expect "the page lists the finished jobs newest first, as the API's history does" \
  test "$(hist_dom)" = "$(hist_ids '')"
expect "the job that was downloaded is Completed on the page" \
  test "$(b_eval "$(hrow "$a").querySelector('[data-f=status]').textContent")" = Completed
expect "its folder is the API's storage" \
  test "$(b_eval "$(hrow "$a").querySelector('[data-f=storage]').textContent")" = "$(sab "mode=history&nzo_ids=$a" | jq -r '.history.slots[0].storage')"
expect "the job with missing articles is Failed, and says why in the API's words" \
  test "$(b_eval "$(hrow "$e").querySelector('[data-f=status]').textContent + ': ' + $(hrow "$e").querySelector('[data-f=message]').textContent")" = "Failed: $(sab "mode=history&nzo_ids=$e" | jq -r '.history.slots[0].fail_message')"
expect "only the failed row has Retry" \
  test "$(b_eval "document.querySelectorAll('#history button[data-post\$=\"/retry\"]').length")" = "$(sab 'mode=history&limit=0&failed_only=1' | jq -r '.history.noofslots')"
expect "the hostile name is the row's text, as it was typed" \
  test "$(b_eval "$(hrow "$h2").querySelector('[data-f=name]').textContent")" = "$HOSTILE"
expect "no img was made of it, and nothing ran" \
  test "$(b_eval "document.querySelectorAll('img').length + ' ' + String(window.__xss)")" = '0 undefined'
expect "a time is a <time> with its own instant" \
  test "$(b_eval "$(hrow "$a").querySelector('time').getAttribute('datetime').endsWith('Z')")" = true

# The same job stays open from the cover screen to the inner screen and back.
b_viewport 344 844 true > /dev/null
expect "Details opens on the cover" b_click "#job-$e .entry-panel > summary"
b_viewport 854 820 true > /dev/null
expect "the failed job remains beside its details when unfolded" b_wait "document.querySelector('#history.inspect #job-$e .entry-panel[open] .entry-detail')?.getBoundingClientRect().left >= $(hrow "$e").getBoundingClientRect().right"
b_shot "$shots/unfolded-details.png" > /dev/null
b_viewport 344 844 true > /dev/null
expect "the selected job stays open when folded" b_wait "!document.querySelector('#history.inspect') && $(hrow "$e").querySelector('.entry-panel').open"
expect "Close returns to the job" b_click "#job-$e [data-browse=close]"
expect "the job has focus" b_wait "$(hrow "$e").contains(document.activeElement) && !$(hrow "$e").querySelector('.entry-panel').open"
b_eval 'scrollTo({top:0,behavior:"instant"});true' > /dev/null

# the screenshots, with a completed job, two failed ones and the hostile name
b_viewport 1280 800 > /dev/null
b_scheme light > /dev/null
b_shot "$shots/history-desktop-light.png" > /dev/null
b_scheme dark > /dev/null
b_shot "$shots/history-desktop-dark.png" > /dev/null
b_viewport 390 844 true > /dev/null
b_shot "$shots/history-phone-dark.png" > /dev/null
b_scheme light > /dev/null
b_shot "$shots/history-phone-light.png" > /dev/null
b_viewport 1280 800 > /dev/null
expect "the four History screenshots were written" test "$(ls "$shots"/history-*.png | wc -l)" = 4

# a job finishes while the page is open
b_eval "window.__marker = 'same page'; true" > /dev/null
missing_nzb gone2 > "$RUN/e.nzb"
live=$(add 'Arrives.Live.2024' e tv 0)
expect "a job that fails while the page is open appears at the top, with no reload" \
  b_wait "document.querySelector('#history > li').id === 'job-$live'" 60
expect "the page was not reloaded" test "$(b_eval 'window.__marker')" = 'same page'
expect "and its list is the API's" test "$(hist_dom)" = "$(hist_ids '')"

# the filters
b_eval "document.querySelector('#history-search').value = 'arrives'; document.querySelector('#history-filter').requestSubmit(); true" > /dev/null
expect "a search keeps the one row the API keeps" b_wait "document.querySelectorAll('#history > li').length === 1" 15
expect "it is the same row, and the address says what was asked" \
  test "$(hist_dom) $(b_eval 'location.search')" = "$(hist_ids 'search=arrives') ?search=arrives"
expect "the page was not reloaded for it" test "$(b_eval 'window.__marker')" = 'same page'
b_eval "document.querySelector('#history-search').value = ''; document.querySelector('#history-failed').click(); true" > /dev/null
expect "Failed only keeps what the API's failed_only keeps" \
  b_wait "Array.from(document.querySelectorAll('#history > li')).map((e) => e.id.slice(4)).join(',') === '$(hist_ids 'failed_only=1')'" 15
b_eval "document.querySelector('#history-cause').value = 'pending'; document.querySelector('#history-filter').requestSubmit(); true" > /dev/null
expect "Needs attention shows the outstanding failures" \
  b_wait "location.search.includes('cause=pending') && document.querySelector('#job-$e') && !!document.querySelector('#job-$h2')" 15
b_eval "document.querySelector('#history-failed').click(); true" > /dev/null
expect "turning off Failed clears the cause too" b_wait "!location.search.includes('cause=') && !document.querySelector('#history-cause').value" 15
expect "Failed only off lists everything again" b_wait "Array.from(document.querySelectorAll('#history > li')).map((e) => e.id.slice(4)).join(',') === '$(hist_ids '')'" 15

# the words of Find, and a bulk act for what they show: the job that failed while the page was open
b_eval "document.querySelector('#history-search').value = '2024 LIVE'; document.querySelector('#history-filter').requestSubmit(); true" > /dev/null
expect "Find takes words in any order and case" b_wait "document.querySelectorAll('#history > li').length === 1 && $(hrow "$live") !== null" 15
expect "the API's search is one text, and finds none" test -z "$(hist_ids 'search=2024%20LIVE')"
expect "the bulk acts count what is shown" \
  test "$(b_eval "Array.from(document.querySelectorAll('[data-bulk]')).map((e) => e.textContent).join('|')")" = 'Retry all failed (1)…|Delete all failed (1)…'
b_click '[data-bulk=failed]' > /dev/null
b_confirm
expect "Delete all failed takes the one job shown" b_wait "$(hrow "$live") === null" 15
expect "and leaves the other failures" both_failed
b_eval "document.querySelector('#history-search').value = ''; document.querySelector('#history-filter').requestSubmit(); true" > /dev/null
expect "an empty Find lists the rest" b_wait "Array.from(document.querySelectorAll('#history > li')).map((e) => e.id.slice(4)).join(',') === '$(hist_ids '')'" 15

# the buttons
b_click "#job-$e button[data-post\$='/retry']" > /dev/null
expect "Retry takes the failed job's row off the page" b_wait "$(hrow "$e") === null" 15
expect "and its id is gone from the API's history: the job is a new one" test -z "$(history_status "$e")"
folder=$(sab "mode=history&nzo_ids=$a" | jq -r '.history.slots[0].storage')
b_click "#job-$h2 button[data-menu]" > /dev/null
b_click "#row-menu button[data-act='archive']" > /dev/null
expect "Archive takes the row off the page" b_wait "$(hrow "$h2") === null" 15
expect "and the API has it in the archive" test "$(sab "mode=history&archive=1&nzo_ids=$h2" | jq -r '.history.slots[0].archive')" = true
expect "the job's files are there before Delete and its files" test -d "$folder"
b_click "#job-$a button[data-menu]" > /dev/null
b_click "#row-menu button[data-act='delete/files']" > /dev/null
b_confirm
expect "Delete with files (and Yes in the dialog) takes the row off the page" b_wait "$(hrow "$a") === null" 15
expect "the API's history has not got it" test -z "$(history_status "$a")"
expect "and its folder is gone" test ! -e "$folder"
b_click ".tabs a[href\$='archived=1']" > /dev/null
expect "Archived lists the archive: the hostile job is in it" b_wait "$(hrow "$h2") !== null" 15

# --- log out everywhere (on Settings, Security: the account menu logs this browser out only)
second=$(curl -si -m 20 -H "Origin: $WEB_URL" -d "password=$password" "$WEB_URL/login" | sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
expect "a second session, made with curl, works" test "$(curl -s -m 20 -o /dev/null -w '%{http_code}' -b "fusenet_session=$second" "$WEB_URL/queue")" = 200
b_goto "$WEB_URL/settings/security" > /dev/null
b_click "#sessions form[action\$='/logout/everywhere'] button" > /dev/null
b_confirm
expect "Log out everywhere (the page's dialog says yes) sends the browser to the login" b_wait "location.pathname === '/login'" 15
expect "the session made with curl is dead too" \
  test "$(curl -s -m 20 -o /dev/null -w '%{http_code} %{redirect_url}' -b "fusenet_session=$second" "$WEB_URL/")" = "303 $WEB_URL/login"

# --- nothing went wrong in the page
b_problems > "$d/problems.json"
expect "no CSP violation in any page of the journey" test "$(jq -c .csp "$d/problems.json")" = '[]'
expect "no script error in any page of the journey" test "$(jq -c .errors "$d/problems.json")" = '[]'
expect "no native alert, confirm or prompt opened: the page asks in its own dialog" test "$(jq -c .dialogs "$d/problems.json")" = '[]'
expect "the only console errors are the stream's 401 once the session ended, and the 422 of the file that is no NZB" \
  test "$(jq -r '[.console[] | select(contains("status of 401") or contains("status of 422") | not)] | length' "$d/problems.json")" = 0
finish
