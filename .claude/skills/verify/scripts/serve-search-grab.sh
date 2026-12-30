#!/usr/bin/env bash
# Journey: the Search and Indexers pages in a real browser, against the real binary, three fake
# Newznab indexers and a news server (feature: serve-search-grab, plan M8). Headless Chrome, driven
# over the DevTools protocol by crates/fusenet-cli/tests/browser/drive.mjs (Node 22, no packages):
#   - the Search page asks no indexer until a search is made;
#   - a search over three indexers lists the releases the aggregate API lists, in its order, once
#     each (one post that two indexers list is one row, the better priority's copy, with a badge
#     that names its two sources and a disclosure of both), each with where a grab would put it;
#   - the headers of the results table sort it: a click on Title orders the rows by title and puts
#     the sort in the address, a second click reverses it, Age is the default again with nothing in
#     the address, a reload keeps the sort and a sort that is no column is a sentence;
#   - an indexer that is rate limited is named above the results with its error, and the others
#     are still listed;
#   - one click on Grab adds the job (with the release linked, in the category its number picks),
#     the row says Queued while the queue is paused, Downloading with a percent once it runs, and
#     Completed when it is done (a release with two sources says which one the job came from),
#     and a search afterwards marks the release as Completed;
#   - the Indexers page (Settings, Indexers; /indexers answers 308 there) lists the three with their health (the held one says until when and why),
#     and its Test lifts the hold;
#   - both pages in desktop and phone width, light and dark, are saved as PNGs;
#   - no CSP violation or script error on either page.
# A machine with no Chrome or no Node 22 says SKIP. Needs:
#   PAYLOAD="a.bin:2000000" scripts/launch.sh --part-size 100000 --serve --serve-news --serve-indexer --slow 100000
# (four connections of 100 kB/s each: the file is 5 s of downloading, so the row is seen to run).
# Writes evidence/serve-search-grab/ in the run directory: result.txt, the screenshots
# search-<desktop|phone>-<light|dark>.png and indexers-<desktop|phone>-<light|dark>.png, browser.txt.
#
# usage: scripts/serve-search-grab.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
. "$here/browser.sh"
use_run "${1:-}"
begin serve-search-grab

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-search-grab.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] && [ "${INDEXER_PORT:-0}" != 0 ] || { echo "launch with --serve --serve-news --serve-indexer" >&2; exit 2; }

d=$RUN/evidence/serve-search-grab
mkdir -p "$d"
if ! browser_start 1280 800 light 2> "$d/browser-start.txt"; then
  echo "SKIP  there is no browser to drive: $(cat "$d/browser-start.txt")" | tee -a "$RESULT"
  finish
fi
extra=()
trap 'browser_stop; kill "${extra[@]}" 2> /dev/null' EXIT
echo "browser: $BROWSER_VERSION" > "$d/browser.txt"

full=$(web_key)
password=journey-password-2
printf '%s\n' "$password" | "$FUSENET" auth set-password --config "$WEB_DIR/config.toml" > "$d/set-password.txt" 2>&1
expect "auth set-password sets the password of the running server" grep -q 'running server reloaded' "$d/set-password.txt"

# --- two more indexers, started here and listed in the config the server rereads
add_indexer() { # ID NAME SHOW TVDB RELEASES NEWEST PRIORITY
  local id=$1 name=$2 show=$3 tvdb=$4 releases=$5 newest=$6 priority=$7 port
  : > "$RUN/indexer-$id.faults"
  : > "$RUN/indexer-$id.requests"
  nohup "$INDEXER" --nzb "$RUN/post.nzb" --api-key "verify-ui-$id-key-0123456789abcdef0123" \
    --show "$show" --tvdb "$tvdb" --releases "$releases" --newest "$newest" \
    --faults-file "$RUN/indexer-$id.faults" --requests-file "$RUN/indexer-$id.requests" \
    > "$RUN/indexer-$id.out" 2> "$RUN/indexer-$id.err" &
  extra+=($!)
  disown
  for _ in $(seq 100); do grep -q '^listening ' "$RUN/indexer-$id.out" && break; sleep 0.1; done
  port=$(sed -n 's/^listening .*:\([0-9]*\)$/\1/p' "$RUN/indexer-$id.out")
  echo "http://127.0.0.1:$port" > "$RUN/indexer-$id.url"
  {
    echo
    echo "[[indexer]]"
    echo "id = $id"
    echo "name = \"$name\""
    echo "url = \"http://127.0.0.1:$port\""
    echo "api_key = \"verify-ui-$id-key-0123456789abcdef0123\""
    echo "allow_private = true"
    echo "priority = $priority"
  } >> "$WEB_DIR/config.toml"
}
add_indexer 4 Other Other 5555 6 1699998200 25
add_indexer 5 Dup Show 81189 3 1700000000 10
reload=$(curl -s -m 20 -X POST -H "X-Api-Key: $full" "$WEB_URL/native/v1/reload")
expect "the server rereads its config with the two new indexers" test "$reload" = '{"reloaded":true}'

requests_of() { echo "$RUN/indexer-$1.requests"; }
all_synced() {
  indexer_synced
  for id in 4 5; do indexer_synced "$(cat "$RUN/indexer-$id.url")" "$(requests_of "$id")"; done
}
searches() { all_synced; grep -c '^search ' "${1:-$INDEXER_REQUESTS}"; }
row_of() { # SELECTOR-OF-TITLE: the row whose title contains the text, as an expression
  echo "Array.from(document.querySelectorAll('#results tr.release')).find((li) => li.querySelector('[data-f=title]').textContent.includes('$1'))"
}
mark_of() { b_eval "$(row_of "$1")?.querySelector('[data-f=mark]')?.textContent ?? ''"; }
dom_titles() { b_eval "Array.from(document.querySelectorAll('#results [data-f=title]')).map((e) => e.textContent).join('\n')"; }

# --- the login form
expect "the login page loads" b_goto "$WEB_URL/login"
b_eval "document.querySelector('#password').value = '$password'; document.querySelector('form').requestSubmit(); true" > /dev/null
expect "the right password lands on Home" b_wait "location.pathname === '/' && document.querySelector('h1').textContent === 'Home'" 15

# --- the empty Search page asks nobody
expect "the Search page loads" b_goto "$WEB_URL/search"
expect "it has the form, and its title is Search - fusenet" test "$(b_eval "document.title + ' ' + (document.querySelector('#search-form [name=q]') !== null)")" = 'Search - fusenet true'
expect "it is one row (the box, Category, Indexer, Search) and says nothing under it" \
  test "$(b_eval "(() => { const tops = ['#search-q', '#search-cat', '#search-indexer', '#search-form button[type=submit]'].map((s) => document.querySelector(s).getBoundingClientRect().top); return (Math.max(...tops) - Math.min(...tops) < 20) + '|' + document.querySelector('#search-results').textContent.trim(); })()")" = 'true|' 
expect "it has no result, and no indexer was asked anything" \
  test "$(b_eval "document.querySelectorAll('#results tr.release').length")|$(searches)|$(searches "$(requests_of 4)")|$(searches "$(requests_of 5)")" = '0|0|0|0'

# --- a search over three indexers
b_eval "document.querySelector('#search-form [name=q]').value = ''; document.querySelector('#search-form').requestSubmit(); true" > /dev/null
expect "the newest releases of three indexers are listed: 8 of Show (3 of them folded) and 6 of Other" \
  b_wait "document.querySelectorAll('#results tr.release').length === 14" 30
curl -s -m 30 -H "X-Api-Key: $full" "$WEB_URL/api/v1/search?type=search" | jq -r '.[].title' > "$d/api-titles.txt"
dom_titles > "$d/page-titles.txt"
expect "they are the releases of the API's search, in its order, each once" cmp -s "$d/api-titles.txt" "$d/page-titles.txt"
expect "the 3 posts that two indexers list are the copies of Dup, the better priority" \
  test "$(b_eval "Array.from(document.querySelectorAll('#results tr.release')).filter((li) => li.querySelector('[data-f=indexer]').textContent === 'Dup').length")" = 3
expect "those 3 rows have a badge that names their two sources and a closed disclosure of two copies" \
  test "$(b_eval "Array.from(document.querySelectorAll('#results tr.release')).filter((li) => li.querySelector('[data-f=sources]')?.textContent === '2 sources' && li.querySelector('[data-f=source-names]').textContent === 'Dup, Fake' && li.querySelectorAll('tr.copy').length === 2 && !li.querySelector('details').open).length")" = 3
expect "no other row has a badge" \
  test "$(b_eval "document.querySelectorAll('#results [data-f=sources]').length")" = 3
expect "each row says where a grab would put it: tv" \
  test "$(b_eval "Array.from(document.querySelectorAll('#results [data-f=lands]')).every((e) => e.textContent === 'tv')")" = true
expect "each has a size, an age and a Grab button, and no mark" \
  test "$(b_eval "Array.from(document.querySelectorAll('#results tr.release')).every((li) => li.querySelector('[data-f=size]').textContent.endsWith('B') && li.querySelector('[data-f=age]').textContent !== '' && li.querySelector('button[data-grab]') !== null && li.querySelector('[data-f=mark]') === null)")" = true
expect "no link of the page carries an indexer key" \
  test "$(b_eval "Array.from(document.querySelectorAll('a')).filter((a) => a.href.includes('verify-')).length")" = 0

# --- the headers sort the table, and the address holds the sort
jq -r 'sort_by(.title | ascii_downcase | gsub("[^a-z0-9]"; "")) | .[].title' \
  <(curl -s -m 30 -H "X-Api-Key: $full" "$WEB_URL/api/v1/search?type=search") > "$d/api-titles-by-title.txt"
sorted_to() { # SORT ORDER: waits until the address and the header say so
  b_wait "new URL(location.href).searchParams.get('sort') === '$1' && new URL(location.href).searchParams.get('order') === '$2' && document.querySelector('#results th[aria-sort]').textContent.trim().toLowerCase() === '$1' && document.querySelectorAll('#results tr.release').length === 14" 15
}
expect "the Title header is a link, and Age, the newest first, is the column in use" \
  test "$(b_eval "document.querySelector('#results th a[data-sort=title]') !== null && document.querySelector('#results th[aria-sort=ascending]').textContent.trim()")" = Age
b_click "#results th a[data-sort=title]" > /dev/null
expect "a click on Title puts sort=title&order=asc in the address and marks the header" sorted_to title asc
dom_titles > "$d/page-titles-by-title.txt"
expect "the rows are the API's releases by title, as letters and digits in lower case" cmp -s "$d/api-titles-by-title.txt" "$d/page-titles-by-title.txt"
expect "the form carries the sort to the next search" \
  test "$(b_eval "document.querySelector('#search-form [name=sort]').value + ' ' + document.querySelector('#search-form [name=order]').value")" = 'title asc'
b_click "#results th a[data-sort=title]" > /dev/null
expect "a second click on Title reverses it" sorted_to title desc
dom_titles > "$d/page-titles-by-title-desc.txt"
expect "and the rows are the same list the other way" \
  test "$(tac "$d/api-titles-by-title.txt" | cmp - "$d/page-titles-by-title-desc.txt" && echo same)" = same
b_eval "location.reload(); true" > /dev/null
expect "a reload keeps the sort" sorted_to title desc
expect "a sort of the whole search of 14 releases says nothing of what it left out" \
  test "$(b_eval "document.querySelector('[data-f=count]').textContent + '|' + (document.querySelector('[data-f=sort-note]') === null)")" = '14 releases|true'
b_click "#results th a[data-sort=age]" > /dev/null
expect "Age is the default again: nothing in the address, the API's order" \
  b_wait "!new URL(location.href).searchParams.has('sort') && document.querySelectorAll('#results tr.release').length === 14" 15
dom_titles > "$d/page-titles-again.txt"
expect "and the rows are the API's" cmp -s "$d/api-titles.txt" "$d/page-titles-again.txt"
b_goto "$WEB_URL/search?type=search&q=&sort=grabs&order=asc" > /dev/null
expect "a link with a sort in it opens sorted: the Grabs header says ascending" \
  b_wait "document.querySelector('#results th[aria-sort=ascending]')?.textContent.trim() === 'Grabs'" 15
b_goto "$WEB_URL/search?type=search&q=&sort=bogus" > /dev/null
expect "a sort that is no column is a sentence and no row" \
  b_wait "(document.querySelector('[data-f=problem]')?.textContent ?? '').startsWith('Sort by') && document.querySelectorAll('#results tr.release').length === 0" 15
b_goto "$WEB_URL/search?type=search&q=" > /dev/null
b_wait "document.querySelectorAll('#results tr.release').length === 14" 30 > /dev/null

# --- an indexer that is rate limited is named, and the others are still listed
echo '--rate-limit 30' > "$RUN/indexer-4.faults"
all_synced
b_goto "$WEB_URL/search?type=search&q=S01E02" > /dev/null
expect "with Other rate limited the page lists the Show release of episode 2" b_wait "document.querySelectorAll('#results tr.release').length === 1" 30
expect "and a note says Other's own limit is reached, in a sentence" \
  test "$(b_eval "document.querySelector('#search-notes li[data-indexer=\"4\"]')?.firstChild.textContent.trim() ?? ''")" = 'Other says its request limit is reached. Try again in 1 minute.'

expect "S01E02 in the text is read as season 1, episode 2, and the page says so" \
  test "$(b_eval "document.querySelector('[data-f=read]').textContent + '|' + document.getElementById('search-season').value + document.getElementById('search-ep').value + '|' + document.getElementById('search-cat').value")" = 'Read S01E02 from the text: searching TV, season 1, episode 2.|12|5000'
expect "each row has a Grab and a menu that grabs into another category" \
  test "$(b_eval "$(row_of 'Show.S01E02').querySelectorAll('.grab-menu [data-grab-into]').length >= 2")" = true

# --- one click: Queued while the queue is paused, Downloading, Completed
sab 'mode=pause' > /dev/null
b_eval "$(row_of 'Show.S01E02').querySelector('[data-peek]').click(); true" > /dev/null
expect "both indexers appear beside the selected release" \
  b_wait "(() => {
    const detail = document.querySelector('#reader');
    const row = $(row_of 'Show.S01E02');
    return detail?.querySelector('dl').innerText.includes('Dup · Fake') &&
      row.getBoundingClientRect().right <= detail.getBoundingClientRect().left + 1;
  })()" 20
b_viewport 344 770 true > /dev/null
expect "folding keeps the same release on the cover" \
  b_wait "(() => {
    const detail = document.querySelector('#reader');
    const title = $(row_of 'Show.S01E02').querySelector('[data-f=title]');
    return detail?.querySelector('h2').textContent === title.textContent &&
      getComputedStyle(detail).position === 'fixed' &&
      title.getBoundingClientRect().bottom <= detail.getBoundingClientRect().top + 1;
  })()" 20
b_click '#reader [data-act=grab]' > /dev/null
expect "the row says Queued after one click (the queue is paused)" b_wait "$(row_of 'Show.S01E02')?.querySelector('[data-f=mark]')?.textContent === 'Queued'" 20
expect "the tray follows the job the row queued" b_wait "document.querySelector('#reader a[href*=\"/queue#job-\"]') !== null" 20
b_click '#reader [data-step=close]' > /dev/null
b_viewport 1280 800 > /dev/null
expect "and the Grab button is gone from it" test "$(b_eval "$(row_of 'Show.S01E02').querySelector('button[data-grab]') === null")" = true
title=$(b_eval "$(row_of 'Show.S01E02').querySelector('[data-f=title]').textContent")
id=$(sab 'mode=queue' | jq -r --arg title "$title" '.queue.slots[] | select(.filename == $title) | .nzo_id')
expect "the API's queue has the job, named for the release, in the category tv" \
  test "$(sab 'mode=queue' | jq -r --arg id "$id" '.queue.slots[] | select(.nzo_id == $id) | .cat + " " + .status')" = 'tv Queued'
expect "the job names its release and its door: the UI" \
  test "$(db "SELECT release_indexer || '|' || release_title || '|' || grab_origin || '|' || source FROM job WHERE nzo_id = '$id'")" = "Dup|$title|ui|grab"

# --- the screenshots, with a job queued and an indexer held
shots=$d
shoot() { # PAGE: the page's four screenshots
  b_viewport 1280 800 > /dev/null
  b_scheme light > /dev/null
  b_shot "$shots/$1-desktop-light.png" > /dev/null
  b_scheme dark > /dev/null
  b_shot "$shots/$1-desktop-dark.png" > /dev/null
  b_viewport 390 844 true > /dev/null
  b_shot "$shots/$1-phone-dark.png" > /dev/null
  b_scheme light > /dev/null
  b_shot "$shots/$1-phone-light.png" > /dev/null
  b_viewport 1280 800 > /dev/null
}
shoot search
expect "the four screenshots of the Search page were written" test "$(ls "$shots"/search-*.png | wc -l)" = 4
b_viewport 2000 900 > /dev/null
b_scheme light > /dev/null
b_shot "$shots/wide-search-light.png" > /dev/null
b_scheme dark > /dev/null
b_shot "$shots/wide-search-dark.png" > /dev/null
b_scheme light > /dev/null
b_viewport 1280 800 > /dev/null
expect "the Search results span the page's width at 2000 px" \
  test "$(b_eval "(() => { const l = document.getElementById('results'); return l.getBoundingClientRect().width > 1000; })()")" = true

sab 'mode=resume' > /dev/null
expect "the row says Downloading once the queue runs" b_wait "$(row_of 'Show.S01E02')?.querySelector('[data-f=mark]')?.textContent === 'Downloading'" 30
expect "with a percent beside it" b_wait "($(row_of 'Show.S01E02')?.querySelector('[data-f=pct]')?.textContent ?? '').endsWith('%')" 30
expect "the row says Completed when the job is done" b_wait "$(row_of 'Show.S01E02')?.querySelector('[data-f=mark]')?.textContent === 'Completed'" 90
expect "the row of a release with two sources says which one the job came from" \
  test "$(b_eval "$(row_of 'Show.S01E02').querySelector('[data-f=via]')?.textContent ?? ''")" = 'from Dup'
expect "and the API's history agrees" test "$(sab 'mode=history&limit=5' | jq -r --arg id "$id" '.history.slots[] | select(.nzo_id == $id) | .status')" = Completed
expect "a row that is done no longer asks the server" test "$(b_eval "document.querySelector('#state-' + $(row_of 'Show.S01E02').id.slice(8)).hasAttribute('hx-trigger')")" = false

# --- the same search again marks it
: > "$RUN/indexer-4.faults"
all_synced
b_goto "$WEB_URL/search?type=search&q=Show" > /dev/null
expect "a later search lists Show again, and the release is marked Completed with no Grab button" \
  b_wait "$(row_of 'Show.S01E02')?.querySelector('[data-f=mark]')?.textContent === 'Completed' && $(row_of 'Show.S01E02').querySelector('button[data-grab]') === null" 30
expect "every other release of Show still offers its Grab" \
  test "$(b_eval "Array.from(document.querySelectorAll('#results tr.release')).filter((li) => li.querySelector('button[data-grab]') !== null).length")" = 7

# --- the Indexers page, a tab of Settings
expect "the old address /indexers answers 308 to /settings/indexers, with its query" \
  test "$(curl -s -m 20 -o /dev/null -w '%{http_code} %{redirect_url}' "$WEB_URL/indexers?x=1")" = "308 $WEB_URL/settings/indexers?x=1"
echo '--rate-limit 30' > "$RUN/indexer-4.faults"
all_synced
b_goto "$WEB_URL/search?type=search&q=S01E03" > /dev/null
b_wait "document.querySelectorAll('#search-notes li').length === 1" 30 > /dev/null
b_goto "$WEB_URL/settings/indexers" > /dev/null
expect "each indexer says what it was asked as a label over a number, and has Test, Edit and Turn off in that order" \
  test "$(b_eval "Array.from(document.querySelectorAll('#indexer-3 .item-facts dt, #indexer-3 .item-actions > button, #indexer-3 .item-actions > details > summary .edit-word')).map((e) => e.textContent).join('|')")" = 'Priority|Searches, last 24 h|Grabs, last 24 h|Test|Edit|Turn off'
expect "the Indexers page lists the three indexers in the order of the file" \
  test "$(b_eval "Array.from(document.querySelectorAll('#indexers li.indexer')).map((li) => li.id).join(' ')")" = 'indexer-3 indexer-4 indexer-5'
expect "Fake and Dup are Working" \
  test "$(b_eval "['3', '5'].map((id) => document.querySelector('#indexer-' + id + ' [data-f=status]').textContent).join(' ')")" = 'Working Working'
expect "Other's chip says Limit reached, and its line says whose limit and when it is asked again" \
  test "$(b_eval "document.querySelector('#indexer-4 [data-f=status]').textContent + '|' + document.querySelector('#indexer-4 [data-f=error]').textContent")" = 'Limit reached|The indexer says its request limit is reached. fusenet asks it again in 1 minute.'
expect "no key is on the page, and each key field holds the mask" \
  test "$(b_eval "document.body.innerHTML.includes('verify-') + ' ' + Array.from(document.querySelectorAll('input[name=api_key]')).filter((e) => e.value === '**********').length")" = 'false 3'
expect "Allow private address comes with its warning" \
  test "$(b_eval "document.querySelector('#add-url .hint').textContent")" = 'Only for an indexer on your own network, such as NZBHydra2.'
shoot indexers
expect "the four screenshots of the Indexers page were written" test "$(ls "$shots"/indexers-*.png | wc -l)" = 4
expect "the forms that add an indexer are shut until their button, and each indexer's form until its Edit" \
  test "$(b_eval "['#add-url [name=name]', '#indexer-3 [name=priority]'].map((s) => document.querySelector(s).checkVisibility()).join(' ')")" = 'false false'
# list_shots clicks a summary to open an item's form; an indexer's Edit is a button in its row.
indexer_list_shots() {
  local dir=$1 state scheme size label w h mobile
  mkdir -p "$dir"
  for state in closed open; do
    b_viewport 1280 800 false > /dev/null
    b_goto "$WEB_URL/settings/indexers" > /dev/null
    if [ "$state" = open ]; then
      b_click "#indexer-3 [data-act=edit]" > /dev/null
      b_click "#indexer-new > summary" > /dev/null
    fi
    for scheme in light dark; do
      b_scheme "$scheme" > /dev/null
      for size in "desktop 1280 800 false" "wide 2000 800 false" "phone 390 844 true"; do
        read -r label w h mobile <<< "$size"
        [ "$state" = open ] && { [ "$mobile" = true ] && h=3000 || h=1500; }
        b_viewport "$w" "$h" "$mobile" > /dev/null
        b_eval "new Promise((done) => setTimeout(done, 400))" > /dev/null
        b_shot "$dir/indexers-$state-$label-$scheme.png" > /dev/null
      done
    done
  done
  b_scheme light > /dev/null
  b_viewport 1280 800 false > /dev/null
}
indexer_list_shots "$ROOT/target/verify-evidence/settings-lists"
expect "the twelve screenshots of the Indexers list were written" \
  test "$(ls "$ROOT/target/verify-evidence/settings-lists"/indexers-*.png | wc -l)" = 12

: > "$RUN/indexer-4.faults"
all_synced
b_click "#indexer-4 button[data-act=test]" > /dev/null
expect "Test lifts the hold: Other is Working, and the row says the test passed" \
  b_wait "document.querySelector('#indexer-4 [data-f=status]').textContent === 'Working' && document.querySelector('#indexer-4 [data-f=result]').textContent === 'Test passed.'" 30

# --- an indexer that answers with a server error is failing, in its own words
echo '--error 500:900:Internal error, the database is down' > "$RUN/indexer-4.faults"
all_synced
b_goto "$WEB_URL/search?type=search&q=S01E04" > /dev/null
b_wait "document.querySelectorAll('#search-notes li').length === 1" 30 > /dev/null
expect "the note says Other is failing and gives what it said, not a request limit" \
  test "$(b_eval "document.querySelector('#search-notes li[data-indexer=\"4\"]')?.firstChild.textContent.trim() ?? ''")" = 'Other is failing: The indexer answered with an error: Internal error, the database is down. fusenet tries again in 5 minutes.'
b_goto "$WEB_URL/settings/indexers" > /dev/null
expect "on Indexers, Other is Failing with the same words and when it is asked again" \
  test "$(b_eval "document.querySelector('#indexer-4 [data-f=status]').textContent + '|' + document.querySelector('#indexer-4 [data-f=error]').textContent")" = 'Failing|The indexer answered with an error: Internal error, the database is down. fusenet asks it again in 5 minutes.'
expect "no page shows the HTTP library's text or an OS error" \
  test "$(b_eval "/error sending request|os error|tcp connect/.test(document.body.textContent)")" = false
: > "$RUN/indexer-4.faults"
all_synced

# --- the system reports use local observations of the search and download
b_click ".indexers-bar a[href$='#indexer-performance']" > /dev/null
expect "Performance on Indexers opens the reports on System" \
  b_wait "document.querySelector('#indexer-performance:target')" 15
b_click "#delivery summary" > /dev/null
b_click "#indexer-performance summary" > /dev/null
expect "the news server supplied all 20 segments with no misses or rescues" \
  test "$(b_eval "Array.from(document.querySelectorAll('#delivery td'), cell => cell.textContent).join('|')")" = '20 of 20 asked (100%)|0|20|0|0'
expect "five titles appear only on Fake, six only on Other and none only on Dup" \
  test "$(b_eval "Array.from(document.querySelectorAll('#indexer-performance [data-label=\"Titles here only\"]'), cell => cell.textContent).join('|')")" = '5 of 8|6 of 6|0 of 3'
expect "Dup supplied the completed download, with a recorded fetch time" \
  test "$(b_eval "(() => { const row = document.querySelector('#indexer-performance tbody tr:last-child'); return /[0-9]+ ms/.test(row.querySelector('[data-label=\"Mean fetch\"]').textContent) && row.querySelector('[data-label=\"Downloads completed\"]').textContent === '1 of 1 (100%)'; })()")" = true
for width in 344 854 1280; do
  b_viewport "$width" 900 true > /dev/null
  b_eval "document.querySelector('#indexer-performance').scrollIntoView({behavior: 'instant'}); true" > /dev/null
  b_shot "$d/performance-$width.png" > /dev/null
done
expect "local download history starts disabled" test "$(b_eval "document.querySelector('#use-history').value")" = 0
b_eval "document.querySelector('#use-history').value = '1'; true" > /dev/null
b_click '#indexer-performance button' > /dev/null
expect "the saved preference survives the redirect to System" \
  b_wait "location.hash === '#indexer-performance' && document.querySelector('#use-history')?.value === '1'" 15

# --- nothing went wrong in the page
b_problems > "$d/problems.json"
expect "no CSP violation in either page" test "$(jq -c .csp "$d/problems.json")" = '[]'
expect "no script error in either page" test "$(jq -c .errors "$d/problems.json")" = '[]'
expect "no native alert, confirm or prompt opened: the page asks in its own dialog" test "$(jq -c .dialogs "$d/problems.json")" = '[]'
expect "no indexer key is in a log, an output or a database page of the server" \
  sh -c "! grep -rqF -e 'verify-ui-' -e '$INDEXER_KEY' '$WEB_DIR/fusenet.db'* '$WEB_DIR/logs' '$RUN/web.out' '$RUN/web.err'"
finish
